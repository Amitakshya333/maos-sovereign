use crate::decode_bounded_utf8;
use sovereign_types::{Result, SandboxLimits, SandboxOutput, SovereignError};
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::time::Duration;
use tokio::io::AsyncReadExt;
use tokio::process::Command;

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
    let workdir_abs = std::path::absolute(workdir).map_err(|e| {
        SovereignError::Io(format!(
            "failed to resolve sandbox workdir {}: {e}",
            workdir.display()
        ))
    })?;

    let mut command = Command::new(bwrap_path);
    command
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
        .arg("--ro-bind-try")
        .arg("/sbin")
        .arg("/sbin")
        .arg("--proc")
        .arg("/proc")
        .arg("--dev")
        .arg("/dev")
        .arg("--tmpfs")
        .arg("/tmp")
        .arg("--bind")
        .arg(&workdir_abs)
        .arg(&workdir_abs)
        .arg("--chdir")
        .arg(&workdir_abs);

    let cmd_path = Path::new(cmd);
    if cmd_path.is_absolute()
        && !cmd_path.starts_with(&workdir_abs)
        && !cmd_path.starts_with("/usr")
        && !cmd_path.starts_with("/bin")
        && !cmd_path.starts_with("/lib")
    {
        command.arg("--ro-bind").arg(cmd_path).arg(cmd_path);
    }

    command.arg("--").arg(cmd).args(args);
    command
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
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
