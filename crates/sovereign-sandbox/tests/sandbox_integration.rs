use sovereign_sandbox::SovereignSandbox;
use sovereign_types::{Sandbox, SandboxLimits, SovereignError};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

static TEST_DIR_SEQ: AtomicU64 = AtomicU64::new(0);

struct TempDirGuard {
    path: PathBuf,
}

impl TempDirGuard {
    fn new(prefix: &str) -> Self {
        let seq = TEST_DIR_SEQ.fetch_add(1, Ordering::Relaxed);
        let pid = std::process::id();
        let ts = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default()
            .as_nanos();
        let path = std::env::temp_dir().join(format!("sovereign_sbx_{prefix}_{pid}_{seq}_{ts}"));
        std::fs::create_dir_all(&path).expect("create temp test dir");
        Self { path }
    }

    fn path(&self) -> &Path {
        &self.path
    }
}

impl Drop for TempDirGuard {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.path);
    }
}

fn probe_bin_path() -> PathBuf {
    PathBuf::from(env!("CARGO_BIN_EXE_sandbox_probe"))
}

fn should_skip_unavailable(res: &sovereign_types::Result<sovereign_types::SandboxOutput>) -> bool {
    cfg!(not(windows)) && matches!(res, Err(SovereignError::Unavailable(_)))
}

#[tokio::test]
async fn sandbox_blocks_network_and_host_read_and_allows_workdir_write() {
    let sandbox = SovereignSandbox::new();
    let root = TempDirGuard::new("net_fs");
    let workdir = root.path().join("workdir");
    std::fs::create_dir_all(&workdir).unwrap();

    let host_secret = root.path().join("host_secret.txt");
    std::fs::write(&host_secret, "TOP_SECRET_HOST_DATA").unwrap();

    let probe = probe_bin_path();
    let args = vec![
        "--net-target".into(),
        "1.1.1.1:80".into(),
        "--host-read".into(),
        host_secret.to_string_lossy().into_owned(),
    ];

    let res = sandbox
        .run(
            probe.to_str().unwrap(),
            &args,
            &workdir,
            &SandboxLimits::default(),
        )
        .await;

    if should_skip_unavailable(&res) {
        return;
    }

    let out = res.expect("sandbox run should succeed");
    assert_eq!(out.exit_code, 0, "stderr: {}", out.stderr);
    assert!(!out.timed_out);
    assert!(
        out.stdout.contains("WORKDIR_WRITE:OK"),
        "expected WORKDIR_WRITE:OK, got: {}",
        out.stdout
    );
    assert!(
        out.stdout.contains("NET:BLOCKED:"),
        "expected NET:BLOCKED, got: {}",
        out.stdout
    );
    assert!(!out.stdout.contains("NET:LEAKED"));
    assert!(
        out.stdout.contains("HOST_READ:BLOCKED:"),
        "expected HOST_READ:BLOCKED, got: {}",
        out.stdout
    );
    assert!(!out.stdout.contains("TOP_SECRET_HOST_DATA"));

    let written = std::fs::read_to_string(workdir.join("sandbox_verified.txt")).unwrap();
    assert_eq!(written, "CALC_OK=42");

    #[cfg(windows)]
    assert_eq!(out.isolation_tier, "windows_appcontainer");
    #[cfg(target_os = "linux")]
    assert_eq!(out.isolation_tier, "linux_bwrap");
}

#[tokio::test]
async fn sandbox_kills_process_on_timeout() {
    let sandbox = SovereignSandbox::new();
    let root = TempDirGuard::new("timeout");
    let workdir = root.path().join("workdir");
    std::fs::create_dir_all(&workdir).unwrap();

    let probe = probe_bin_path();
    let args = vec!["--sleep-ms".into(), "10000".into()];
    let limits = SandboxLimits {
        timeout_ms: 250,
        ..SandboxLimits::default()
    };

    let res = sandbox
        .run(probe.to_str().unwrap(), &args, &workdir, &limits)
        .await;

    if should_skip_unavailable(&res) {
        return;
    }

    let out = res.expect("sandbox timeout run should return SandboxOutput");
    assert!(out.timed_out, "expected timed_out == true, got {out:?}");
    assert!(!out.stdout.contains("SLEEP_DONE"));
}

#[tokio::test]
async fn sandbox_supports_paths_with_spaces_and_quoted_args() {
    let sandbox = SovereignSandbox::new();
    let root = TempDirGuard::new("spaces");
    let spaced_bin_dir = root.path().join("space dir").join("bin folder");
    let spaced_workdir = root.path().join("space dir").join("work folder");
    std::fs::create_dir_all(&spaced_bin_dir).unwrap();
    std::fs::create_dir_all(&spaced_workdir).unwrap();

    let probe_name = if cfg!(windows) {
        "sandbox probe.exe"
    } else {
        "sandbox probe"
    };
    let copied_probe = spaced_bin_dir.join(probe_name);
    std::fs::copy(probe_bin_path(), &copied_probe).unwrap();

    let host_secret = root.path().join("space dir").join("secret file.txt");
    std::fs::write(&host_secret, "SPACED_SECRET").unwrap();

    let args = vec![
        "--echo".into(),
        r#"value with spaces and "quotes""#.into(),
        "--host-read".into(),
        host_secret.to_string_lossy().into_owned(),
    ];

    let res = sandbox
        .run(
            copied_probe.to_str().unwrap(),
            &args,
            &spaced_workdir,
            &SandboxLimits::default(),
        )
        .await;

    if should_skip_unavailable(&res) {
        return;
    }

    let out = res.expect("spaced path sandbox run should succeed");
    assert_eq!(out.exit_code, 0, "stderr: {}", out.stderr);
    assert!(!out.timed_out);
    assert!(
        out.stdout
            .contains(r#"ECHO:value with spaces and "quotes""#),
        "stdout: {}",
        out.stdout
    );
    assert!(out.stdout.contains("WORKDIR_WRITE:OK"));
    assert!(out.stdout.contains("HOST_READ:BLOCKED:"));
    assert!(!out.stdout.contains("SPACED_SECRET"));
}

#[tokio::test]
async fn sandbox_bounds_large_stdout_and_stderr_without_deadlock() {
    let sandbox = SovereignSandbox::new();
    let root = TempDirGuard::new("output_cap");
    let workdir = root.path().join("workdir");
    std::fs::create_dir_all(&workdir).unwrap();

    let probe = probe_bin_path();
    let args = vec!["--flood-bytes".into(), "131072".into()];
    let limits = SandboxLimits {
        max_output_bytes: 1024,
        ..SandboxLimits::default()
    };

    let res = sandbox
        .run(probe.to_str().unwrap(), &args, &workdir, &limits)
        .await;

    if should_skip_unavailable(&res) {
        return;
    }

    let out = res.expect("bounded flood run should complete without deadlock");
    assert_eq!(out.exit_code, 0);
    assert!(!out.timed_out);
    assert_eq!(out.stdout.len(), 1024);
    assert_eq!(out.stderr.len(), 1024);
}

#[tokio::test]
async fn sandbox_rejects_empty_cmd_empty_workdir_and_missing_exe() {
    let sandbox = SovereignSandbox::new();
    let root = TempDirGuard::new("invalid_inputs");
    let workdir = root.path().join("workdir");
    std::fs::create_dir_all(&workdir).unwrap();

    let empty_cmd = sandbox
        .run("   ", &[], &workdir, &SandboxLimits::default())
        .await
        .expect_err("empty cmd must error");
    assert!(matches!(empty_cmd, SovereignError::InvalidInput(_)));

    let empty_workdir = sandbox
        .run("echo", &[], Path::new(""), &SandboxLimits::default())
        .await
        .expect_err("empty workdir must error");
    assert!(matches!(empty_workdir, SovereignError::InvalidInput(_)));

    let missing_exe = sandbox
        .run(
            "definitely_missing_sovereign_tool_xyz.exe",
            &[],
            &workdir,
            &SandboxLimits::default(),
        )
        .await;
    if should_skip_unavailable(&missing_exe) {
        return;
    }
    assert!(missing_exe.is_err());
}

#[cfg(windows)]
#[tokio::test]
async fn sandbox_can_launch_system_root_cmd_without_acl_mutation() {
    let sandbox = SovereignSandbox::new();
    let root = TempDirGuard::new("sysroot_cmd");
    let workdir = root.path().join("workdir");
    std::fs::create_dir_all(&workdir).unwrap();

    let args = vec!["/C".into(), "echo".into(), "APPCONTAINER_SYS_OK".into()];
    let out = sandbox
        .run("cmd.exe", &args, &workdir, &SandboxLimits::default())
        .await
        .expect("cmd.exe under SystemRoot should launch cleanly in AppContainer");
    assert_eq!(out.exit_code, 0, "stderr: {}", out.stderr);
    assert!(out.stdout.contains("APPCONTAINER_SYS_OK"));
    assert_eq!(out.isolation_tier, "windows_appcontainer");
}
