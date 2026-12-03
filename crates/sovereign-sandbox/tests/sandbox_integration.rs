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

    let probe = workdir.join(if cfg!(windows) {
        "sandbox_probe.exe"
    } else {
        "sandbox_probe"
    });
    std::fs::copy(probe_bin_path(), &probe).unwrap();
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

    let probe = workdir.join(if cfg!(windows) {
        "sandbox_probe.exe"
    } else {
        "sandbox_probe"
    });
    std::fs::copy(probe_bin_path(), &probe).unwrap();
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
    let spaced_workdir = root.path().join("space dir").join("work folder");
    let spaced_bin_dir = spaced_workdir.join("bin folder");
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

    let probe = workdir.join(if cfg!(windows) {
        "sandbox_probe.exe"
    } else {
        "sandbox_probe"
    });
    std::fs::copy(probe_bin_path(), &probe).unwrap();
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

#[cfg(windows)]
#[tokio::test]
async fn sandbox_concurrent_runs_on_shared_workdir_and_dotted_stem_exe() {
    let sandbox = SovereignSandbox::new();
    let root = TempDirGuard::new("concurrent_workdir");
    let workdir = root.path().join("shared_workdir");
    std::fs::create_dir_all(&workdir).unwrap();

    // Place both an extensionless dummy file AND a dotted-stem `.exe` inside workdir
    // to verify `resolve_executable` resolves `probe.v1` -> `probe.v1.exe` without mangling.
    std::fs::write(workdir.join("probe.v1"), b"not an exe").unwrap();
    let dotted_exe = workdir.join("probe.v1.exe");
    std::fs::copy(probe_bin_path(), &dotted_exe).unwrap();

    let limits = SandboxLimits::default();
    let args1 = vec!["--echo".to_string(), "run1".to_string()];
    let args2 = vec!["/C".to_string(), "echo".to_string(), "run2".to_string()];
    let args3 = vec!["/C".to_string(), "echo".to_string(), "run3".to_string()];

    let (r1, r2, r3) = tokio::join!(
        sandbox.run("probe.v1", &args1, &workdir, &limits),
        sandbox.run("cmd", &args2, &workdir, &limits),
        sandbox.run("cmd.exe", &args3, &workdir, &limits),
    );

    let o1 = r1.expect("dotted-stem exe should resolve and run");
    let o2 = r2.expect("concurrent cmd run 2 should succeed");
    let o3 = r3.expect("concurrent cmd run 3 should succeed");
    assert_eq!(o1.exit_code, 0, "stderr: {}", o1.stderr);
    assert!(o1.stdout.contains("ECHO:run1"));
    assert_eq!(o2.exit_code, 0, "stderr: {}", o2.stderr);
    assert!(o2.stdout.contains("run2"));
    assert_eq!(o3.exit_code, 0, "stderr: {}", o3.stderr);
    assert!(o3.stdout.contains("run3"));

    // Verify WorkdirAclGuard revoked all temporary AppContainer SIDs from shared_workdir.
    let icacls = std::process::Command::new("icacls")
        .arg(&workdir)
        .output()
        .expect("run icacls");
    assert!(icacls.status.success());
    let acl_text = String::from_utf8_lossy(&icacls.stdout);
    assert!(
        !acl_text.contains("S-1-15-2-"),
        "expected temporary AppContainer SID ACEs to be revoked from workdir, got:\n{acl_text}"
    );
}

#[tokio::test]
async fn sweep_removes_stale_scratch_dirs_with_readonly_inputs() {
    let root = TempDirGuard::new("sweep");
    let sandbox_root = root.path().join("sandbox");
    let stale_run = sandbox_root.join("sbx_crashed_run");
    let ws = root.path().join("workspace");
    std::fs::create_dir_all(&stale_run).unwrap();
    std::fs::create_dir_all(&ws).unwrap();

    let ro_file = stale_run.join("input.csv");
    std::fs::write(&ro_file, "a,b\n1,2\n").unwrap();
    let mut perms = std::fs::metadata(&ro_file).unwrap().permissions();
    perms.set_readonly(true);
    std::fs::set_permissions(&ro_file, perms).unwrap();

    let report = sovereign_sandbox::sweep_stale_sandbox_state(&sandbox_root, &[&ws]).unwrap();
    assert_eq!(report.removed_entries, 1);
    assert!(!stale_run.exists());
    assert!(sandbox_root.is_dir());
}

#[cfg(windows)]
#[tokio::test]
async fn sandbox_denies_external_or_non_exe_cmd_without_mutating_icacls() {
    let sandbox = SovereignSandbox::new();
    let root = TempDirGuard::new("deny_acl_mutation");
    let workdir = root.path().join("scratch");
    let ws = root.path().join("workspace");
    std::fs::create_dir_all(&workdir).unwrap();
    std::fs::create_dir_all(&ws).unwrap();

    let non_exe_secret = ws.join("ssh_key_note.txt");
    std::fs::write(&non_exe_secret, "private host note").unwrap();
    let before_acl = String::from_utf8_lossy(
        &std::process::Command::new("icacls")
            .arg(&non_exe_secret)
            .output()
            .expect("icacls before")
            .stdout,
    )
    .into_owned();

    let txt_err = sandbox
        .run(
            non_exe_secret.to_str().unwrap(),
            &[],
            &workdir,
            &SandboxLimits::default(),
        )
        .await
        .expect_err("non-.exe/.com file cmd must be denied");
    assert!(
        matches!(txt_err, SovereignError::PolicyDenied(_)),
        "expected PolicyDenied for workspace .txt cmd, got {txt_err:?}"
    );

    let after_acl = String::from_utf8_lossy(
        &std::process::Command::new("icacls")
            .arg(&non_exe_secret)
            .output()
            .expect("icacls after")
            .stdout,
    )
    .into_owned();
    assert_eq!(
        before_acl, after_acl,
        "ACL on non-exe host file must never be mutated"
    );

    // Even an un-staged .exe outside workdir and %SystemRoot% must be rejected rather than ACL-mutated.
    let probe = probe_bin_path();
    let before_probe_acl = String::from_utf8_lossy(
        &std::process::Command::new("icacls")
            .arg(&probe)
            .output()
            .expect("icacls probe before")
            .stdout,
    )
    .into_owned();
    let ext_err = sandbox
        .run(
            probe.to_str().unwrap(),
            &[],
            &workdir,
            &SandboxLimits::default(),
        )
        .await
        .expect_err("external un-staged .exe must be denied");
    assert!(
        matches!(ext_err, SovereignError::PolicyDenied(_)),
        "expected PolicyDenied for external exe, got {ext_err:?}"
    );
    let after_probe_acl = String::from_utf8_lossy(
        &std::process::Command::new("icacls")
            .arg(&probe)
            .output()
            .expect("icacls probe after")
            .stdout,
    )
    .into_owned();
    assert_eq!(before_probe_acl, after_probe_acl);
}

#[cfg(target_os = "linux")]
#[tokio::test]
async fn sandbox_denies_external_non_exec_and_traversal_cmds_on_linux() {
    use std::os::unix::fs::PermissionsExt;

    let sandbox = SovereignSandbox::new();
    let root = TempDirGuard::new("deny_linux_cmds");
    let workdir = root.path().join("scratch");
    std::fs::create_dir_all(&workdir).unwrap();

    // 1. Non-executable file inside workdir must be denied
    let non_exec = workdir.join("notes.txt");
    std::fs::write(&non_exec, "not executable").unwrap();
    let mut perms = std::fs::metadata(&non_exec).unwrap().permissions();
    perms.set_mode(0o644);
    std::fs::set_permissions(&non_exec, perms).unwrap();
    let res_non_exec = sandbox
        .run(
            non_exec.to_str().unwrap(),
            &[],
            &workdir,
            &SandboxLimits::default(),
        )
        .await;
    if should_skip_unavailable(&res_non_exec) {
        return;
    }
    let err_non_exec = res_non_exec.expect_err("non-executable workspace file must be denied");
    assert!(matches!(err_non_exec, SovereignError::PolicyDenied(_)));

    // 2. Host file outside workdir and allowed OS binary dirs must be denied
    let err_etc = sandbox
        .run("/etc/passwd", &[], &workdir, &SandboxLimits::default())
        .await
        .expect_err("host /etc/passwd must be denied");
    assert!(matches!(err_etc, SovereignError::PolicyDenied(_)));

    // 3. Un-staged external executable outside workdir and OS binary dirs must be denied
    let probe = probe_bin_path();
    let err_ext = sandbox
        .run(
            probe.to_str().unwrap(),
            &[],
            &workdir,
            &SandboxLimits::default(),
        )
        .await
        .expect_err("external unstaged binary must be denied");
    assert!(matches!(err_ext, SovereignError::PolicyDenied(_)));

    // 4. Parent-directory traversal must be denied
    let err_trav = sandbox
        .run(
            "/usr/bin/../../etc/passwd",
            &[],
            &workdir,
            &SandboxLimits::default(),
        )
        .await
        .expect_err("traversal cmd must be denied");
    assert!(matches!(err_trav, SovereignError::PolicyDenied(_)));

    // 5. Symlink inside workdir pointing outside workdir must be denied
    let symlink_escape = workdir.join("escape_link");
    std::os::unix::fs::symlink("/etc/passwd", &symlink_escape).unwrap();
    let err_sym = sandbox
        .run(
            symlink_escape.to_str().unwrap(),
            &[],
            &workdir,
            &SandboxLimits::default(),
        )
        .await
        .expect_err("symlink escaping workdir must be denied");
    assert!(matches!(err_sym, SovereignError::PolicyDenied(_)));
}

#[tokio::test]
async fn sandbox_clears_host_environment_and_enforces_minimal_env() {
    let sandbox = SovereignSandbox::new();
    let root = TempDirGuard::new("env_clear");
    let workdir = root.path().join("workdir");
    std::fs::create_dir_all(&workdir).unwrap();

    let probe = workdir.join(if cfg!(windows) {
        "sandbox_probe.exe"
    } else {
        "sandbox_probe"
    });
    std::fs::copy(probe_bin_path(), &probe).unwrap();

    // Pick a real non-empty parent env variable outside the minimal sandbox allowlist
    // (for example CARGO_PKG_NAME, USERPROFILE, or HOSTNAME) without mutating process env.
    let leaked_candidate = std::env::vars()
        .find(|(k, v)| {
            !v.is_empty()
                && !matches!(
                    k.to_ascii_uppercase().as_str(),
                    "PATH"
                        | "PATHEXT"
                        | "COMSPEC"
                        | "SYSTEMROOT"
                        | "SYSTEMDRIVE"
                        | "OS"
                        | "WINDIR"
                        | "LOCALAPPDATA"
                        | "TEMP"
                        | "TMP"
                        | "TMPDIR"
                        | "HOME"
                        | "LANG"
                        | "LC_ALL"
                        | "TERM"
                )
        })
        .map(|(k, _)| k)
        .expect("parent test process should expose at least one non-allowlisted env var");

    let mut args = vec![
        "--env-key".to_owned(),
        leaked_candidate.clone(),
        "--env-key".to_owned(),
        "PATH".to_owned(),
        "--env-key".to_owned(),
        "TEMP".to_owned(),
    ];
    if cfg!(windows) {
        args.push("--env-key".to_owned());
        args.push("LOCALAPPDATA".to_owned());
    } else {
        args.push("--env-key".to_owned());
        args.push("HOME".to_owned());
        args.push("--env-key".to_owned());
        args.push("TMPDIR".to_owned());
    }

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

    let out = res.expect("sandbox env probe should succeed");
    assert_eq!(out.exit_code, 0, "stderr: {}", out.stderr);
    assert!(
        out.stdout
            .contains(&format!("ENV:{leaked_candidate}=MISSING")),
        "expected {leaked_candidate} to be cleared in sandbox env, got:\n{}",
        out.stdout
    );
    assert!(
        !out.stdout.contains("ENV:PATH=MISSING"),
        "PATH should remain set in sandbox env, got:\n{}",
        out.stdout
    );
    if cfg!(windows) {
        let dir_name = workdir.file_name().unwrap().to_str().unwrap();
        assert!(
            out.stdout.contains("ENV:LOCALAPPDATA=")
                && out.stdout.contains(dir_name)
                && out.stdout.contains("ENV:TEMP="),
            "expected Windows sandbox TEMP/LOCALAPPDATA to point at workdir, got:\n{}",
            out.stdout
        );
    } else {
        assert!(
            out.stdout.contains("ENV:TEMP=MISSING")
                && out.stdout.contains("ENV:TMPDIR=/tmp")
                && out.stdout.contains("ENV:HOME=/tmp"),
            "expected Linux sandbox HOME/TMPDIR=/tmp and unset TEMP, got:\n{}",
            out.stdout
        );
    }
}
