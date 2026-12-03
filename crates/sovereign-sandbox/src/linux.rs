use crate::decode_bounded_utf8;
use sovereign_types::{Result, SandboxLimits, SandboxOutput, SovereignError};
use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::{Component, Path, PathBuf};
use std::process::Stdio;
use std::sync::OnceLock;
use std::time::Duration;
use tokio::io::AsyncReadExt;
use tokio::process::Command;

const ALLOWED_LINUX_SYS_BIN_DIRS: [&str; 6] = [
    "/usr/bin",
    "/usr/sbin",
    "/usr/local/bin",
    "/usr/local/sbin",
    "/bin",
    "/sbin",
];

static BWRAP_SUPPORTS_PROC: OnceLock<bool> = OnceLock::new();

fn find_in_path(bin: &str) -> Option<PathBuf> {
    let path_var = std::env::var_os("PATH")?;
    for dir in std::env::split_paths(&path_var) {
        let candidate = dir.join(bin);
        if candidate.is_file() {
            return Some(candidate);
        }
    }
    None
}

fn is_allowed_linux_cmd_path(canon: &Path, workdir_canon: &Path) -> bool {
    if canon.starts_with(workdir_canon) {
        return true;
    }
    for sys_dir in ALLOWED_LINUX_SYS_BIN_DIRS {
        let raw_sys = Path::new(sys_dir);
        if canon.starts_with(raw_sys) {
            return true;
        }
        if let Ok(sys_canon) = fs::canonicalize(raw_sys) {
            if canon.starts_with(sys_canon) {
                return true;
            }
        }
    }
    false
}

fn validate_candidate_executable(candidate: &Path, workdir_canon: &Path) -> Result<PathBuf> {
    let canon = match fs::canonicalize(candidate) {
        Ok(p) => p,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            return Err(SovereignError::Io(format!(
                "sandbox command '{}' not found: {e}",
                candidate.display()
            )));
        }
        Err(e) => {
            return Err(SovereignError::Io(format!(
                "failed to resolve sandbox command '{}': {e}",
                candidate.display()
            )));
        }
    };

    if !is_allowed_linux_cmd_path(&canon, workdir_canon) {
        return Err(SovereignError::PolicyDenied(format!(
            "sandbox command '{}' is outside scratch workdir '{}' and allowed OS binary directories (stage workspace executables via inputs)",
            canon.display(),
            workdir_canon.display()
        )));
    }

    let meta = fs::metadata(&canon).map_err(|e| {
        SovereignError::Io(format!(
            "failed to stat sandbox command '{}': {e}",
            canon.display()
        ))
    })?;
    if !meta.is_file() || (meta.permissions().mode() & 0o111) == 0 {
        return Err(SovereignError::PolicyDenied(format!(
            "sandbox command '{}' is not an executable file",
            canon.display()
        )));
    }

    Ok(canon)
}

fn resolve_linux_executable(cmd: &str, workdir_canon: &Path) -> Result<PathBuf> {
    let cmd_path = Path::new(cmd);
    if cmd_path
        .components()
        .any(|c| matches!(c, Component::ParentDir))
    {
        return Err(SovereignError::PolicyDenied(format!(
            "sandbox command '{cmd}' must not contain '..' path traversal"
        )));
    }

    if cmd_path.is_absolute() || cmd.contains('/') {
        let candidate = if cmd_path.is_absolute() {
            cmd_path.to_path_buf()
        } else {
            workdir_canon.join(cmd_path)
        };
        return validate_candidate_executable(&candidate, workdir_canon);
    }

    let in_workdir = workdir_canon.join(cmd);
    if fs::symlink_metadata(&in_workdir).is_ok() {
        return validate_candidate_executable(&in_workdir, workdir_canon);
    }

    let mut saw_disallowed = false;
    if let Some(path_var) = std::env::var_os("PATH") {
        for dir in std::env::split_paths(&path_var) {
            let candidate = dir.join(cmd);
            if fs::symlink_metadata(&candidate).is_ok() {
                match validate_candidate_executable(&candidate, workdir_canon) {
                    Ok(canon) => return Ok(canon),
                    Err(SovereignError::PolicyDenied(_)) => saw_disallowed = true,
                    Err(_) => {}
                }
            }
        }
    }

    if saw_disallowed {
        return Err(SovereignError::PolicyDenied(format!(
            "sandbox command '{cmd}' resolved only outside scratch workdir '{}' and allowed OS binary directories",
            workdir_canon.display()
        )));
    }

    Err(SovereignError::Io(format!(
        "sandbox command '{cmd}' not found in workdir or PATH"
    )))
}

fn bwrap_supports_proc_mount(bwrap_path: &Path) -> bool {
    *BWRAP_SUPPORTS_PROC.get_or_init(|| {
        let true_bin = if Path::new("/usr/bin/true").exists() {
            "/usr/bin/true"
        } else {
            "/bin/true"
        };
        std::process::Command::new(bwrap_path)
            .arg("--unshare-all")
            .arg("--die-with-parent")
            .arg("--new-session")
            .arg("--ro-bind")
            .arg("/usr")
            .arg("/usr")
            .arg("--ro-bind-try")
            .arg("/lib")
            .arg("/lib")
            .arg("--ro-bind-try")
            .arg("/lib64")
            .arg("/lib64")
            .arg("--ro-bind-try")
            .arg("/bin")
            .arg("/bin")
            .arg("--proc")
            .arg("/proc")
            .arg("--")
            .arg(true_bin)
            .env_clear()
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status()
            .is_ok_and(|s| s.success())
    })
}

async fn read_async_bounded<R: tokio::io::AsyncRead + Unpin>(
    mut reader: R,
    max_bytes: usize,
) -> std::io::Result<String> {
    let mut captured = Vec::with_capacity(max_bytes.min(8192));
    let mut chunk = [0u8; 4096];
    loop {
        let n = reader.read(&mut chunk).await?;
        if n == 0 {
            break;
        }
        if captured.len() < max_bytes {
            let remaining = max_bytes - captured.len();
            let take = remaining.min(n);
            captured.extend_from_slice(&chunk[..take]);
        }
    }
    Ok(decode_bounded_utf8(&captured, max_bytes))
}

enum LinuxLimitEnforcer {
    Prlimit(&'static str),
    Bash(&'static str),
    None,
}

fn detect_linux_limit_enforcer() -> LinuxLimitEnforcer {
    for candidate in ["/usr/bin/prlimit", "/bin/prlimit"] {
        if Path::new(candidate).is_file() {
            return LinuxLimitEnforcer::Prlimit(candidate);
        }
    }
    for candidate in ["/usr/bin/bash", "/bin/bash"] {
        if Path::new(candidate).is_file() {
            return LinuxLimitEnforcer::Bash(candidate);
        }
    }
    LinuxLimitEnforcer::None
}

pub(crate) async fn run_async(
    cmd: &str,
    args: &[String],
    workdir: &Path,
    limits: &SandboxLimits,
) -> Result<SandboxOutput> {
    let bwrap_path = find_in_path("bwrap").ok_or_else(|| {
        SovereignError::Unavailable("bwrap (bubblewrap) is not installed in PATH".into())
    })?;

    tokio::fs::create_dir_all(workdir).await.map_err(|e| {
        SovereignError::Io(format!(
            "failed to create sandbox workdir {}: {e}",
            workdir.display()
        ))
    })?;
    let workdir_canon = tokio::fs::canonicalize(workdir).await.map_err(|e| {
        SovereignError::Io(format!(
            "failed to resolve sandbox workdir {}: {e}",
            workdir.display()
        ))
    })?;

    let cmd_owned = cmd.to_owned();
    let workdir_for_resolve = workdir_canon.clone();
    let bwrap_for_probe = bwrap_path.clone();
    let (resolved_exe, use_proc_mount, limit_enforcer) = tokio::task::spawn_blocking(move || {
        let exe = resolve_linux_executable(&cmd_owned, &workdir_for_resolve)?;
        let proc_ok = bwrap_supports_proc_mount(&bwrap_for_probe);
        let enforcer = detect_linux_limit_enforcer();
        Ok::<_, SovereignError>((exe, proc_ok, enforcer))
    })
    .await
    .map_err(|e| SovereignError::Internal(format!("sandbox setup join failed: {e}")))??;

    let memory_limit_bytes = (limits.max_memory_mb as u64).saturating_mul(1024 * 1024);
    let wants_rlimits = memory_limit_bytes > 0 || limits.max_processes > 0;
    let mut command = Command::new(&bwrap_path);
    command
        .arg("--unshare-all")
        .arg("--die-with-parent")
        .arg("--new-session")
        .arg("--uid")
        .arg("65534")
        .arg("--gid")
        .arg("65534")
        .arg("--cap-drop")
        .arg("ALL")
        .arg("--clearenv")
        .arg("--setenv")
        .arg("PATH")
        .arg("/usr/local/sbin:/usr/local/bin:/usr/sbin:/usr/bin:/sbin:/bin")
        .arg("--setenv")
        .arg("HOME")
        .arg("/tmp")
        .arg("--setenv")
        .arg("TMPDIR")
        .arg("/tmp")
        .arg("--ro-bind")
        .arg("/usr")
        .arg("/usr")
        .arg("--ro-bind-try")
        .arg("/lib")
        .arg("/lib")
        .arg("--ro-bind-try")
        .arg("/lib64")
        .arg("/lib64")
        .arg("--ro-bind-try")
        .arg("/bin")
        .arg("/bin")
        .arg("--ro-bind-try")
        .arg("/sbin")
        .arg("/sbin");

    if use_proc_mount {
        command.arg("--proc").arg("/proc");
    } else {
        // Container/VM environments with overmounted /proc entries deny userns procfs mounts;
        // an empty /proc keeps host PIDs hidden without failing sandbox launch.
        command.arg("--dir").arg("/proc");
    }

    command.arg("--dev").arg("/dev");
    if memory_limit_bytes > 0 {
        // Bound tmpfs so temporary files can't bypass the per-process RLIMIT_AS cap.
        command.arg("--size").arg(memory_limit_bytes.to_string());
    }
    command
        .arg("--tmpfs")
        .arg("/tmp")
        .arg("--bind")
        .arg(&workdir_canon)
        .arg(&workdir_canon)
        .arg("--chdir")
        .arg(&workdir_canon)
        .arg("--");

    if wants_rlimits {
        // Enforce RLIMIT_AS / RLIMIT_NPROC via prlimit (portable across dash/bash hosts)
        // after switching to UID 65534 inside the unshared namespace.
        match limit_enforcer {
            LinuxLimitEnforcer::Prlimit(prlimit_bin) => {
                command.arg(prlimit_bin);
                if memory_limit_bytes > 0 {
                    command.arg(format!("--as={memory_limit_bytes}"));
                }
                if limits.max_processes > 0 {
                    command.arg(format!("--nproc={}", limits.max_processes));
                }
                command.arg("--");
            }
            LinuxLimitEnforcer::Bash(bash_bin) => {
                command
                    .arg(bash_bin)
                    .arg("-c")
                    .arg(
                        r#"
if [ "$1" -gt 0 ]; then ulimit -v "$1" || exit $?; fi
if [ "$2" -gt 0 ]; then ulimit -u "$2" || exit $?; fi
shift 2
exec "$@"
"#,
                    )
                    .arg("sandbox-limit")
                    .arg(((limits.max_memory_mb as u64).saturating_mul(1024)).to_string())
                    .arg(limits.max_processes.to_string());
            }
            LinuxLimitEnforcer::None => {
                return Err(SovereignError::Unavailable(
                    "neither prlimit nor bash is installed to enforce Linux sandbox resource limits"
                        .into(),
                ));
            }
        }
    }

    command.arg(&resolved_exe).args(args);
    command
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .env_clear()
        .kill_on_drop(true);

    let mut child = command
        .spawn()
        .map_err(|e| SovereignError::Io(format!("failed to spawn bwrap: {e}")))?;

    let stdout_pipe = child
        .stdout
        .take()
        .ok_or_else(|| SovereignError::Internal("missing child stdout pipe".into()))?;
    let stderr_pipe = child
        .stderr
        .take()
        .ok_or_else(|| SovereignError::Internal("missing child stderr pipe".into()))?;

    let max_out = limits.max_output_bytes;
    let stdout_task = tokio::spawn(read_async_bounded(stdout_pipe, max_out));
    let stderr_task = tokio::spawn(read_async_bounded(stderr_pipe, max_out));

    let wait_res =
        tokio::time::timeout(Duration::from_millis(limits.timeout_ms), child.wait()).await;

    let (timed_out, exit_code) = match wait_res {
        Ok(Ok(status)) => (false, status.code().unwrap_or(-1)),
        Ok(Err(e)) => {
            return Err(SovereignError::Io(format!("bwrap wait failed: {e}")));
        }
        Err(_) => {
            let _ = child.kill().await;
            let _ = child.wait().await;
            (true, -1)
        }
    };

    let stdout = stdout_task
        .await
        .map_err(|e| SovereignError::Internal(format!("stdout reader task failed: {e}")))?
        .map_err(|e| SovereignError::Io(format!("stdout read failed: {e}")))?;
    let stderr = stderr_task
        .await
        .map_err(|e| SovereignError::Internal(format!("stderr reader task failed: {e}")))?
        .map_err(|e| SovereignError::Io(format!("stderr read failed: {e}")))?;

    Ok(SandboxOutput {
        exit_code,
        stdout,
        stderr,
        timed_out,
        isolation_tier: "linux_bwrap".into(),
    })
}
