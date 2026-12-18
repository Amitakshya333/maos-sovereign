use std::collections::{HashMap, HashSet};
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr};
use std::ptr;

use sovereign_types::{NetStatus, SocketObservation};
use tracing::warn;
use windows_sys::Win32::Foundation::{
    CloseHandle, GetLastError, ERROR_INSUFFICIENT_BUFFER, ERROR_NO_MORE_FILES, FILETIME, HANDLE,
    INVALID_HANDLE_VALUE, NO_ERROR,
};
use windows_sys::Win32::NetworkManagement::IpHelper::{
    GetExtendedTcpTable, GetExtendedUdpTable, MIB_TCP6ROW_OWNER_PID, MIB_TCP6TABLE_OWNER_PID,
    MIB_TCPROW_OWNER_PID, MIB_TCPTABLE_OWNER_PID, MIB_UDP6ROW_OWNER_PID, MIB_UDP6TABLE_OWNER_PID,
    MIB_UDPROW_OWNER_PID, MIB_UDPTABLE_OWNER_PID, TCP_TABLE_OWNER_PID_ALL, UDP_TABLE_OWNER_PID,
};
use windows_sys::Win32::Networking::WinSock::{AF_INET, AF_INET6};
use windows_sys::Win32::System::Diagnostics::ToolHelp::{
    CreateToolhelp32Snapshot, Process32FirstW, Process32NextW, PROCESSENTRY32W, TH32CS_SNAPPROCESS,
};
use windows_sys::Win32::System::Threading::{
    GetProcessTimes, OpenProcess, PROCESS_QUERY_LIMITED_INFORMATION,
};

use crate::{aggregate_status, classify_remote, is_loopback_ip, LanMailTarget, RemoteKind};

const MAX_TABLE_ATTEMPTS: usize = 4;

struct HandleGuard(HANDLE);

impl Drop for HandleGuard {
    fn drop(&mut self) {
        if self.0 != INVALID_HANDLE_VALUE && !self.0.is_null() {
            // SAFETY: `self.0` is a valid Win32 snapshot handle owned exclusively by this guard.
            unsafe {
                CloseHandle(self.0);
            }
        }
    }
}

pub(crate) fn snapshot_process_tree(root_pid: u32, allowed: &[LanMailTarget]) -> NetStatus {
    let allowed_pids = match collect_process_tree(root_pid) {
        Ok(pids) => pids,
        Err(err) => {
            warn!(error = %err, root_pid, "netmon process tree collection failed");
            return NetStatus::MonitorError(err);
        }
    };

    let mut lan_obs = Vec::new();
    let mut viol_obs = Vec::new();

    if let Err(err) = scan_tcp_v4(&allowed_pids, allowed, &mut lan_obs, &mut viol_obs) {
        warn!(error = %err, "netmon TCPv4 scan failed");
        return NetStatus::MonitorError(err);
    }
    if let Err(err) = scan_tcp_v6(&allowed_pids, allowed, &mut lan_obs, &mut viol_obs) {
        warn!(error = %err, "netmon TCPv6 scan failed");
        return NetStatus::MonitorError(err);
    }
    if let Err(err) = scan_udp_v4(&allowed_pids, allowed, &mut lan_obs, &mut viol_obs) {
        warn!(error = %err, "netmon UDPv4 scan failed");
        return NetStatus::MonitorError(err);
    }
    if let Err(err) = scan_udp_v6(&allowed_pids, allowed, &mut lan_obs, &mut viol_obs) {
        warn!(error = %err, "netmon UDPv6 scan failed");
        return NetStatus::MonitorError(err);
    }

    aggregate_status(lan_obs, viol_obs)
}

fn collect_process_tree(root_pid: u32) -> Result<HashSet<u32>, String> {
    // SAFETY: `CreateToolhelp32Snapshot` with `TH32CS_SNAPPROCESS` takes no pointers and
    // returns `INVALID_HANDLE_VALUE` on failure.
    let snap = unsafe { CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0) };
    if snap == INVALID_HANDLE_VALUE || snap.is_null() {
        // SAFETY: `GetLastError` reads the calling thread's last-error code.
        let code = unsafe { GetLastError() };
        return Err(format!("CreateToolhelp32Snapshot failed (gle={code})"));
    }
    let _guard = HandleGuard(snap);

    let mut pairs = Vec::new();
    // SAFETY: `PROCESSENTRY32W` is a plain C struct with `dwSize` initialized before calling
    // `Process32FirstW` / `Process32NextW`.
    unsafe {
        let mut entry: PROCESSENTRY32W = std::mem::zeroed();
        entry.dwSize = std::mem::size_of::<PROCESSENTRY32W>() as u32;
        if Process32FirstW(snap, &mut entry) == 0 {
            let code = GetLastError();
            return Err(format!("Process32FirstW failed (gle={code})"));
        }
        loop {
            pairs.push((entry.th32ProcessID, entry.th32ParentProcessID));
            if Process32NextW(snap, &mut entry) == 0 {
                let code = GetLastError();
                if code != ERROR_NO_MORE_FILES {
                    return Err(format!("Process32NextW failed (gle={code})"));
                }
                break;
            }
        }
    }

    let mut tree = HashSet::new();
    let mut creation_times = HashMap::new();
    tree.insert(root_pid);
    if let Some(root_ct) = process_creation_time(root_pid) {
        creation_times.insert(root_pid, root_ct);
    }

    loop {
        let before = tree.len();
        for &(pid, ppid) in &pairs {
            // PID 0 (System Idle Process) has ppid 0; avoid pulling it into unrelated trees.
            if pid == 0 || tree.contains(&pid) || !tree.contains(&ppid) {
                continue;
            }
            // Reject stale parent-PID matches caused by Windows PID reuse: a real child
            // cannot have started earlier than its parent process.
            let parent_ct = creation_times.get(&ppid).copied();
            let child_ct = process_creation_time(pid);
            if matches!((child_ct, parent_ct), (Some(c), Some(p)) if c < p) {
                continue;
            }
            tree.insert(pid);
            if let Some(c) = child_ct {
                creation_times.insert(pid, c);
            }
        }
        if tree.len() == before {
            break;
        }
    }
    Ok(tree)
}

fn process_creation_time(pid: u32) -> Option<u64> {
    if pid == 0 {
        return None;
    }
    // SAFETY: `OpenProcess` with `PROCESS_QUERY_LIMITED_INFORMATION` returns NULL on error
    // or a handle that `HandleGuard` closes cleanly after `GetProcessTimes`.
    let handle = unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid) };
    if handle.is_null() {
        return None;
    }
    let _guard = HandleGuard(handle);

    let mut create = FILETIME {
        dwLowDateTime: 0,
        dwHighDateTime: 0,
    };
    let mut exit = FILETIME {
        dwLowDateTime: 0,
        dwHighDateTime: 0,
    };
    let mut kernel = FILETIME {
        dwLowDateTime: 0,
        dwHighDateTime: 0,
    };
    let mut user = FILETIME {
        dwLowDateTime: 0,
        dwHighDateTime: 0,
    };
    let ok = unsafe { GetProcessTimes(handle, &mut create, &mut exit, &mut kernel, &mut user) };
    if ok == 0 {
        return None;
    }
    Some(((create.dwHighDateTime as u64) << 32) | (create.dwLowDateTime as u64))
}

/// Queries a Win32 IP Helper table into an 8-byte aligned buffer, retrying if the
/// table grows between sizing and retrieval.
unsafe fn fetch_iphlp_table(
    api_name: &str,
    mut query: impl FnMut(*mut std::ffi::c_void, *mut u32) -> u32,
) -> Result<(Vec<u64>, usize), String> {
    let mut needed: u32 = 0;
    let rc = query(ptr::null_mut(), &mut needed);
    if rc != ERROR_INSUFFICIENT_BUFFER && rc != NO_ERROR {
        return Err(format!("{api_name} sizing failed (rc={rc})"));
    }

    for _ in 0..MAX_TABLE_ATTEMPTS {
        let alloc_bytes = (needed as usize).saturating_add(4096);
        let word_len = alloc_bytes.div_ceil(std::mem::size_of::<u64>());
        let mut buf = vec![0u64; word_len];
        let mut buf_bytes = u32::try_from(buf.len() * std::mem::size_of::<u64>())
            .map_err(|_| format!("{api_name} buffer size overflow"))?;

        let rc2 = query(buf.as_mut_ptr().cast::<std::ffi::c_void>(), &mut buf_bytes);
        if rc2 == NO_ERROR {
            return Ok((buf, buf_bytes as usize));
        }
        if rc2 == ERROR_INSUFFICIENT_BUFFER {
            needed = buf_bytes;
            continue;
        }
        return Err(format!("{api_name} read failed (rc={rc2})"));
    }

    Err(format!(
        "{api_name} exceeded {MAX_TABLE_ATTEMPTS} buffer resize attempts"
    ))
}

/// Reads the entry count and returns a slice over `Row` after verifying buffer bounds.
unsafe fn table_rows<'a, Table: 'a, Row: 'a>(
    buf: &'a [u64],
    valid_bytes: usize,
    rows_ptr: impl FnOnce(&'a Table) -> *const Row,
    num_entries: impl FnOnce(&'a Table) -> u32,
) -> Result<&'a [Row], String> {
    let buf_bytes = valid_bytes.min(std::mem::size_of_val(buf));
    if buf_bytes < std::mem::size_of::<u32>() {
        return Err("Win32 socket table buffer smaller than entry header".into());
    }
    let count = *(buf.as_ptr().cast::<u32>()) as usize;
    if count == 0 {
        return Ok(&[]);
    }
    if buf_bytes < std::mem::size_of::<Table>() {
        return Err("Win32 socket table buffer smaller than table header".into());
    }

    let table = &*(buf.as_ptr().cast::<Table>());
    let reported_count = num_entries(table) as usize;
    let first_row = rows_ptr(table);
    let header_offset = (first_row as usize).saturating_sub(buf.as_ptr() as usize);
    let total_needed = reported_count
        .checked_mul(std::mem::size_of::<Row>())
        .and_then(|rows_bytes| header_offset.checked_add(rows_bytes))
        .ok_or_else(|| "Win32 socket table size overflow".to_string())?;

    if total_needed > buf_bytes {
        return Err(format!(
            "Win32 socket table truncated: needed {total_needed} bytes, got {buf_bytes}"
        ));
    }

    Ok(std::slice::from_raw_parts(first_row, reported_count))
}

fn port_from_dw(dw_port: u32) -> u16 {
    u16::from_be(dw_port as u16)
}

fn scan_tcp_v4(
    allowed_pids: &HashSet<u32>,
    allowed: &[LanMailTarget],
    lan_obs: &mut Vec<SocketObservation>,
    viol_obs: &mut Vec<SocketObservation>,
) -> Result<(), String> {
    // SAFETY: `fetch_iphlp_table` supplies a valid buffer and `valid_bytes` populated by
    // `GetExtendedTcpTable`, and `table_rows` validates all bounds before slicing.
    unsafe {
        let (buf, valid_bytes) = fetch_iphlp_table("GetExtendedTcpTable(AF_INET)", |p, sz| {
            GetExtendedTcpTable(p, sz, 0, AF_INET as u32, TCP_TABLE_OWNER_PID_ALL, 0)
        })?;
        let rows = table_rows::<MIB_TCPTABLE_OWNER_PID, MIB_TCPROW_OWNER_PID>(
            &buf,
            valid_bytes,
            |t| t.table.as_ptr(),
            |t| t.dwNumEntries,
        )?;
        for row in rows {
            if !allowed_pids.contains(&row.dwOwningPid) {
                continue;
            }
            let local_ip = IpAddr::V4(Ipv4Addr::from(u32::from_be(row.dwLocalAddr)));
            let local_port = port_from_dw(row.dwLocalPort);
            let remote_ip = IpAddr::V4(Ipv4Addr::from(u32::from_be(row.dwRemoteAddr)));
            let remote_port = port_from_dw(row.dwRemotePort);
            let obs = SocketObservation {
                pid: row.dwOwningPid,
                protocol: "tcp4".into(),
                local_addr: SocketAddr::new(local_ip, local_port).to_string(),
                remote_addr: SocketAddr::new(remote_ip, remote_port).to_string(),
            };
            match classify_remote(remote_ip, remote_port, allowed) {
                RemoteKind::LanScoped => lan_obs.push(obs),
                RemoteKind::External => viol_obs.push(obs),
                RemoteKind::Loopback => {}
            }
        }
    }
    Ok(())
}

fn scan_tcp_v6(
    allowed_pids: &HashSet<u32>,
    allowed: &[LanMailTarget],
    lan_obs: &mut Vec<SocketObservation>,
    viol_obs: &mut Vec<SocketObservation>,
) -> Result<(), String> {
    // SAFETY: `fetch_iphlp_table` supplies a valid buffer and `valid_bytes` populated by
    // `GetExtendedTcpTable`, and `table_rows` validates all bounds before slicing.
    unsafe {
        let (buf, valid_bytes) = fetch_iphlp_table("GetExtendedTcpTable(AF_INET6)", |p, sz| {
            GetExtendedTcpTable(p, sz, 0, AF_INET6 as u32, TCP_TABLE_OWNER_PID_ALL, 0)
        })?;
        let rows = table_rows::<MIB_TCP6TABLE_OWNER_PID, MIB_TCP6ROW_OWNER_PID>(
            &buf,
            valid_bytes,
            |t| t.table.as_ptr(),
            |t| t.dwNumEntries,
        )?;
        for row in rows {
            if !allowed_pids.contains(&row.dwOwningPid) {
                continue;
            }
            let local_ip = IpAddr::V6(Ipv6Addr::from(row.ucLocalAddr));
            let local_port = port_from_dw(row.dwLocalPort);
            let remote_ip = IpAddr::V6(Ipv6Addr::from(row.ucRemoteAddr));
            let remote_port = port_from_dw(row.dwRemotePort);
            let obs = SocketObservation {
                pid: row.dwOwningPid,
                protocol: "tcp6".into(),
                local_addr: SocketAddr::new(local_ip, local_port).to_string(),
                remote_addr: SocketAddr::new(remote_ip, remote_port).to_string(),
            };
            match classify_remote(remote_ip, remote_port, allowed) {
                RemoteKind::LanScoped => lan_obs.push(obs),
                RemoteKind::External => viol_obs.push(obs),
                RemoteKind::Loopback => {}
            }
        }
    }
    Ok(())
}

fn scan_udp_v4(
    allowed_pids: &HashSet<u32>,
    allowed: &[LanMailTarget],
    lan_obs: &mut Vec<SocketObservation>,
    viol_obs: &mut Vec<SocketObservation>,
) -> Result<(), String> {
    // Windows `MIB_UDPROW_OWNER_PID` exposes only the bound local address/port (no remote peer).
    // Any UDP socket bound outside loopback (`127.0.0.1`) can transmit to external hosts and is
    // flagged as a violation for fail-closed monitoring.
    // SAFETY: `fetch_iphlp_table` supplies a valid buffer and `valid_bytes` populated by
    // `GetExtendedUdpTable`, and `table_rows` validates all bounds before slicing.
    unsafe {
        let (buf, valid_bytes) = fetch_iphlp_table("GetExtendedUdpTable(AF_INET)", |p, sz| {
            GetExtendedUdpTable(p, sz, 0, AF_INET as u32, UDP_TABLE_OWNER_PID, 0)
        })?;
        let rows = table_rows::<MIB_UDPTABLE_OWNER_PID, MIB_UDPROW_OWNER_PID>(
            &buf,
            valid_bytes,
            |t| t.table.as_ptr(),
            |t| t.dwNumEntries,
        )?;
        for row in rows {
            if !allowed_pids.contains(&row.dwOwningPid) {
                continue;
            }
            let local_ip = IpAddr::V4(Ipv4Addr::from(u32::from_be(row.dwLocalAddr)));
            let local_port = port_from_dw(row.dwLocalPort);
            if local_port != 0 && !is_loopback_ip(local_ip) {
                let obs = SocketObservation {
                    pid: row.dwOwningPid,
                    protocol: "udp4".into(),
                    local_addr: SocketAddr::new(local_ip, local_port).to_string(),
                    remote_addr: "0.0.0.0:0".into(),
                };
                if allowed
                    .iter()
                    .any(|target| target.matches(local_ip, local_port))
                {
                    lan_obs.push(obs);
                } else {
                    viol_obs.push(obs);
                }
            }
        }
    }
    Ok(())
}

fn scan_udp_v6(
    allowed_pids: &HashSet<u32>,
    allowed: &[LanMailTarget],
    lan_obs: &mut Vec<SocketObservation>,
    viol_obs: &mut Vec<SocketObservation>,
) -> Result<(), String> {
    // SAFETY: `fetch_iphlp_table` supplies a valid buffer and `valid_bytes` populated by
    // `GetExtendedUdpTable`, and `table_rows` validates all bounds before slicing.
    unsafe {
        let (buf, valid_bytes) = fetch_iphlp_table("GetExtendedUdpTable(AF_INET6)", |p, sz| {
            GetExtendedUdpTable(p, sz, 0, AF_INET6 as u32, UDP_TABLE_OWNER_PID, 0)
        })?;
        let rows = table_rows::<MIB_UDP6TABLE_OWNER_PID, MIB_UDP6ROW_OWNER_PID>(
            &buf,
            valid_bytes,
            |t| t.table.as_ptr(),
            |t| t.dwNumEntries,
        )?;
        for row in rows {
            if !allowed_pids.contains(&row.dwOwningPid) {
                continue;
            }
            let local_ip = IpAddr::V6(Ipv6Addr::from(row.ucLocalAddr));
            let local_port = port_from_dw(row.dwLocalPort);
            if local_port != 0 && !is_loopback_ip(local_ip) {
                let obs = SocketObservation {
                    pid: row.dwOwningPid,
                    protocol: "udp6".into(),
                    local_addr: SocketAddr::new(local_ip, local_port).to_string(),
                    remote_addr: "[::]:0".into(),
                };
                if allowed
                    .iter()
                    .any(|target| target.matches(local_ip, local_port))
                {
                    lan_obs.push(obs);
                } else {
                    viol_obs.push(obs);
                }
            }
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::net::UdpSocket;

    #[test]
    fn non_loopback_udp_socket_triggers_violation() {
        let _guard = crate::tests::SOCKET_TEST_LOCK
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        let udp = UdpSocket::bind("0.0.0.0:0").expect("bind udp");
        udp.connect("192.0.2.1:9999").expect("connect udp");

        let status = snapshot_process_tree(std::process::id(), &[]);
        match status {
            NetStatus::Violation(obs) => {
                assert!(obs
                    .iter()
                    .any(|o| o.pid == std::process::id() && o.protocol == "udp4"));
            }
            other => panic!("expected NetStatus::Violation for UDP socket, got {other:?}"),
        }
    }

    #[test]
    fn child_process_tree_includes_current_process() {
        let tree = collect_process_tree(std::process::id()).expect("collect_process_tree");
        assert!(tree.contains(&std::process::id()));
        assert!(!tree.contains(&0));
    }
}
