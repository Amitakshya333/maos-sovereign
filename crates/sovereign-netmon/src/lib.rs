//! Process-tree socket monitor and air-gap canary.
//!
//! Implements [`sovereign_types::NetMonitor`] across Windows (ToolHelp + IP Helper)
//! and Linux (`/proc`), failing closed (`NetStatus::MonitorError`) on any OS/parse
//! error or unsupported platform.

use std::net::IpAddr;
use std::path::Path;

use sovereign_types::{
    NetMonitor, NetStatus, Result, Sandbox, SandboxLimits, SandboxOutput, SovereignError,
};

#[cfg(any(target_os = "linux", test))]
mod linux;
#[cfg(windows)]
mod windows;

/// Returns the crate version string for workspace wiring compatibility.
#[must_use]
pub fn netmon_stub_version() -> &'static str {
    env!("CARGO_PKG_VERSION")
}

/// OS-backed process-tree socket monitor implementing [`NetMonitor`].
#[derive(Debug, Default, Clone, Copy)]
pub struct SovereignNetMonitor;

impl SovereignNetMonitor {
    /// Creates a new [`SovereignNetMonitor`].
    #[must_use]
    pub fn new() -> Self {
        Self
    }
}

impl NetMonitor for SovereignNetMonitor {
    fn snapshot(&self, root_pid: u32) -> NetStatus {
        #[cfg(windows)]
        {
            windows::snapshot_process_tree(root_pid)
        }
        #[cfg(target_os = "linux")]
        {
            linux::snapshot_process_tree(root_pid)
        }
        #[cfg(not(any(windows, target_os = "linux")))]
        {
            let _ = root_pid;
            NetStatus::MonitorError("netmon unavailable on this OS".into())
        }
    }
}

fn output_has_marker(output: &SandboxOutput, markers: &[&str]) -> bool {
    output
        .stdout
        .lines()
        .chain(output.stderr.lines())
        .any(|line| {
            let trimmed = line.trim();
            markers.iter().any(|m| trimmed.starts_with(m))
        })
}

/// Runs an outbound-network canary probe inside `sandbox` without coupling to a
/// concrete sandbox implementation.
///
/// Fails closed if `probe_cmd` is empty, if the sandbox returns an error, or if
/// the probe reports `CANARY_NET:LEAKED` or `NET:LEAKED` in stdout/stderr.
pub async fn canary(
    sandbox: &dyn Sandbox,
    probe_cmd: &str,
    probe_args: &[String],
    workdir: &Path,
    limits: &SandboxLimits,
) -> Result<SandboxOutput> {
    if probe_cmd.trim().is_empty() {
        return Err(SovereignError::InvalidInput(
            "canary probe_cmd must not be empty".into(),
        ));
    }

    let output = sandbox.run(probe_cmd, probe_args, workdir, limits).await?;
    if output_has_marker(&output, &["CANARY_NET:LEAKED", "NET:LEAKED"]) {
        return Err(SovereignError::PolicyDenied(
            "canary probe detected an outbound network leak inside sandbox".into(),
        ));
    }
    Ok(output)
}

/// Returns `true` if a [`SandboxOutput`] from a canary probe indicates outbound
/// network access was blocked.
#[must_use]
pub fn is_canary_blocked(output: &SandboxOutput) -> bool {
    if output.timed_out || output_has_marker(output, &["CANARY_NET:LEAKED", "NET:LEAKED"]) {
        return false;
    }
    output_has_marker(output, &["CANARY_NET:BLOCKED", "NET:BLOCKED"]) || output.exit_code != 0
}

/// Returns `true` if `ip` is a loopback address, including IPv4-mapped IPv6
/// loopback addresses such as `::ffff:127.0.0.1`.
#[cfg_attr(not(any(windows, target_os = "linux")), allow(dead_code))]
pub(crate) fn is_loopback_ip(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V4(v4) => v4.is_loopback(),
        IpAddr::V6(v6) => {
            v6.is_loopback() || v6.to_ipv4_mapped().is_some_and(|v4| v4.is_loopback())
        }
    }
}

/// Returns `true` if `ip` is an unspecified address (`0.0.0.0`, `::`, or
/// `::ffff:0.0.0.0`).
#[cfg_attr(not(any(windows, target_os = "linux")), allow(dead_code))]
pub(crate) fn is_unspecified_ip(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V4(v4) => v4.is_unspecified(),
        IpAddr::V6(v6) => {
            v6.is_unspecified() || v6.to_ipv4_mapped().is_some_and(|v4| v4.is_unspecified())
        }
    }
}

/// Returns `true` when a remote peer endpoint constitutes a non-loopback
/// external network observation.
#[cfg_attr(not(any(windows, target_os = "linux")), allow(dead_code))]
pub(crate) fn is_external_remote(remote_ip: IpAddr, remote_port: u16) -> bool {
    remote_port != 0 && !is_unspecified_ip(remote_ip) && !is_loopback_ip(remote_ip)
}

#[cfg(test)]
mod tests {
    use super::*;
    use async_trait::async_trait;
    use std::net::{Ipv4Addr, Ipv6Addr, TcpListener, TcpStream, UdpSocket};
    use std::sync::{Arc, Mutex};
    use std::time::Duration;

    /// Serializes tests that inspect or mutate sockets on `std::process::id()`.
    pub(crate) static SOCKET_TEST_LOCK: Mutex<()> = Mutex::new(());

    type RecordedRun = (String, Vec<String>, String);

    #[derive(Clone)]
    struct MockSandbox {
        recorded: Arc<Mutex<Vec<RecordedRun>>>,
        response: std::result::Result<SandboxOutput, SovereignError>,
    }

    #[async_trait]
    impl Sandbox for MockSandbox {
        async fn run(
            &self,
            cmd: &str,
            args: &[String],
            workdir: &Path,
            _limits: &SandboxLimits,
        ) -> Result<SandboxOutput> {
            self.recorded.lock().expect("lock").push((
                cmd.to_string(),
                args.to_vec(),
                workdir.to_string_lossy().into_owned(),
            ));
            self.response.clone()
        }
    }

    #[test]
    fn ip_classification_handles_ipv4_mapped_ipv6() {
        let mapped_loopback = IpAddr::V6(Ipv4Addr::LOCALHOST.to_ipv6_mapped());
        let mapped_unspec = IpAddr::V6(Ipv4Addr::UNSPECIFIED.to_ipv6_mapped());
        let mapped_ext = IpAddr::V6(Ipv4Addr::new(192, 0, 2, 1).to_ipv6_mapped());

        assert!(is_loopback_ip(mapped_loopback));
        assert!(!is_external_remote(mapped_loopback, 443));
        assert!(is_unspecified_ip(mapped_unspec));
        assert!(!is_external_remote(mapped_unspec, 443));
        assert!(is_external_remote(mapped_ext, 80));
        assert!(!is_external_remote(IpAddr::V6(Ipv6Addr::LOCALHOST), 80));
        assert!(!is_external_remote(
            IpAddr::V4(Ipv4Addr::new(192, 0, 2, 1)),
            0
        ));
    }

    #[test]
    fn loopback_only_process_tree_is_clean() {
        let _guard = SOCKET_TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let monitor = SovereignNetMonitor::new();
        let listener = TcpListener::bind("127.0.0.1:0").expect("bind loopback tcp");
        let addr = listener.local_addr().expect("local addr");
        let _client = TcpStream::connect(addr).expect("connect loopback tcp");
        let _accepted = listener.accept().expect("accept loopback tcp");
        let _udp = UdpSocket::bind("127.0.0.1:0").expect("bind loopback udp");

        let status = monitor.snapshot(std::process::id());
        if cfg!(any(windows, target_os = "linux")) {
            assert_eq!(status, NetStatus::Clean);
        } else {
            assert!(
                matches!(status, NetStatus::MonitorError(ref msg) if msg.contains("unavailable")),
                "expected fail-closed MonitorError on unsupported OS, got {status:?}"
            );
        }
    }

    #[test]
    fn non_loopback_test_socket_reports_violation() {
        let _guard = SOCKET_TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let monitor = SovereignNetMonitor::new();
        if !cfg!(any(windows, target_os = "linux")) {
            let status = monitor.snapshot(std::process::id());
            assert!(
                matches!(status, NetStatus::MonitorError(ref msg) if msg.contains("unavailable")),
                "expected fail-closed MonitorError on unsupported OS, got {status:?}"
            );
            return;
        }

        // Spawn a short-lived thread attempting a TCP connect to RFC 5737 TEST-NET-1
        // (192.0.2.1:80). While the handshake is in SYN_SENT (or pending), the OS
        // TCP table records remote_addr 192.0.2.1:80 owned by this PID.
        let (tx, rx) = std::sync::mpsc::channel();
        let handle = std::thread::spawn(move || {
            let _ = tx.send(());
            let _ = TcpStream::connect_timeout(
                &"192.0.2.1:80".parse().expect("valid socket addr"),
                Duration::from_millis(1500),
            );
        });
        rx.recv().expect("thread started");

        let mut observed = None;
        for _ in 0..30 {
            match monitor.snapshot(std::process::id()) {
                NetStatus::Violation(obs)
                    if obs.iter().any(|o| o.remote_addr.contains("192.0.2.1")) =>
                {
                    observed = Some(obs);
                    break;
                }
                NetStatus::MonitorError(err) => {
                    panic!("netmon failed with MonitorError: {err}");
                }
                _ => std::thread::sleep(Duration::from_millis(25)),
            }
        }

        let _ = handle.join();
        let obs = observed.expect("expected NetStatus::Violation containing 192.0.2.1");
        assert!(obs
            .iter()
            .any(|o| o.pid == std::process::id() && o.remote_addr.contains("192.0.2.1")));
    }

    #[tokio::test]
    async fn canary_returns_blocked_sandbox_output() {
        let recorded = Arc::new(Mutex::new(Vec::new()));
        let sandbox = MockSandbox {
            recorded: Arc::clone(&recorded),
            response: Ok(SandboxOutput {
                exit_code: 0,
                stdout: "SANDBOX_WRITE:OK\nCANARY_NET:BLOCKED:permission denied\n".into(),
                stderr: String::new(),
                timed_out: false,
                isolation_tier: "windows_appcontainer".into(),
            }),
        };

        let args = vec!["--probe".to_string()];
        let workdir = Path::new("C:\\temp\\space dir");
        let limits = SandboxLimits::default();
        let out = canary(&sandbox, "canary_probe.exe", &args, workdir, &limits)
            .await
            .expect("blocked canary should succeed");

        assert!(is_canary_blocked(&out));
        assert_eq!(out.isolation_tier, "windows_appcontainer");
        let calls = recorded.lock().expect("lock");
        assert_eq!(calls.len(), 1);
        assert_eq!(calls[0].0, "canary_probe.exe");
        assert_eq!(calls[0].1, args);
    }

    #[tokio::test]
    async fn canary_rejects_network_leak_and_sandbox_failure() {
        let leaking_sandbox = MockSandbox {
            recorded: Arc::new(Mutex::new(Vec::new())),
            response: Ok(SandboxOutput {
                exit_code: 0,
                stdout: "CANARY_NET:LEAKED\n".into(),
                stderr: String::new(),
                timed_out: false,
                isolation_tier: "none".into(),
            }),
        };
        let err = canary(
            &leaking_sandbox,
            "canary_probe.exe",
            &[],
            Path::new("."),
            &SandboxLimits::default(),
        )
        .await
        .expect_err("leaking canary must fail closed");
        assert!(matches!(err, SovereignError::PolicyDenied(_)));

        let unavailable_sandbox = MockSandbox {
            recorded: Arc::new(Mutex::new(Vec::new())),
            response: Err(SovereignError::Unavailable("sandbox missing".into())),
        };
        let err2 = canary(
            &unavailable_sandbox,
            "canary_probe.exe",
            &[],
            Path::new("."),
            &SandboxLimits::default(),
        )
        .await
        .expect_err("unavailable sandbox must propagate error");
        assert!(matches!(err2, SovereignError::Unavailable(_)));

        // Verify compatibility with sovereign-sandbox's `sandbox_probe` output prefixes.
        let probe_blocked = MockSandbox {
            recorded: Arc::new(Mutex::new(Vec::new())),
            response: Ok(SandboxOutput {
                exit_code: 0,
                stdout: "WORKDIR_WRITE:OK\nNET:BLOCKED:PermissionDenied:access denied\n".into(),
                stderr: String::new(),
                timed_out: false,
                isolation_tier: "windows_appcontainer".into(),
            }),
        };
        let probe_out = canary(
            &probe_blocked,
            "sandbox_probe.exe",
            &[],
            Path::new("."),
            &SandboxLimits::default(),
        )
        .await
        .expect("blocked sandbox_probe should pass canary");
        assert!(is_canary_blocked(&probe_out));

        let probe_leaked = MockSandbox {
            recorded: Arc::new(Mutex::new(Vec::new())),
            response: Ok(SandboxOutput {
                exit_code: 0,
                stdout: "WORKDIR_WRITE:OK\nNET:LEAKED\n".into(),
                stderr: String::new(),
                timed_out: false,
                isolation_tier: "none".into(),
            }),
        };
        let err3 = canary(
            &probe_leaked,
            "sandbox_probe.exe",
            &[],
            Path::new("."),
            &SandboxLimits::default(),
        )
        .await
        .expect_err("leaked sandbox_probe must fail closed");
        assert!(matches!(err3, SovereignError::PolicyDenied(_)));

        // Timed-out probe with exit_code = -1 must NOT be treated as verified blocked.
        let timed_out_probe = SandboxOutput {
            exit_code: -1,
            stdout: String::new(),
            stderr: String::new(),
            timed_out: true,
            isolation_tier: "windows_appcontainer".into(),
        };
        assert!(!is_canary_blocked(&timed_out_probe));
    }
}
