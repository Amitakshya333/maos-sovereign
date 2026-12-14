//! Isolated code execution sandbox (Windows AppContainer + JobObject, Linux bwrap).
//! INGEST implements I4 in this crate.

#[cfg(windows)]
mod windows;

#[cfg(target_os = "linux")]
mod linux;

use async_trait::async_trait;
use sovereign_types::{Result, Sandbox, SandboxLimits, SandboxOutput, SovereignError};
use std::fs;
use std::io::Read;
use std::path::Path;

/// Summary of startup sandbox cleanup across `sandbox_root` and extra workspace roots.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub struct SandboxSweepReport {
    pub revoked_aces: usize,
    pub removed_entries: usize,
}

/// Remove a file or directory tree after clearing any read-only permissions on staged files.
pub fn remove_dir_all_force(path: &Path) -> Result<()> {
    if !path.exists() {
        return Ok(());
    }
    clear_readonly_recursive(path)?;
    if path.is_dir() {
        fs::remove_dir_all(path).map_err(|e| {
            SovereignError::Io(format!(
                "failed removing sandbox scratch '{}': {e}",
                path.display()
            ))
        })?;
    } else {
        fs::remove_file(path).map_err(|e| {
            SovereignError::Io(format!(
                "failed removing sandbox file '{}': {e}",
                path.display()
            ))
        })?;
    }
    Ok(())
}

fn clear_readonly_recursive(path: &Path) -> Result<()> {
    let Ok(meta) = fs::symlink_metadata(path) else {
        return Ok(());
    };
    if meta.file_type().is_symlink() {
        return Ok(());
    }
    if meta.is_dir() {
        if let Ok(entries) = fs::read_dir(path) {
            for entry in entries.flatten() {
                clear_readonly_recursive(&entry.path())?;
            }
        }
    }
    let mut perms = meta.permissions();
    if perms.readonly() {
        #[allow(clippy::permissions_set_readonly_false)]
        perms.set_readonly(false);
        let _ = fs::set_permissions(path, perms);
    }
    Ok(())
}

/// Revoke any stale AppContainer ACEs left by crashed runs on `extra_roots`/`sandbox_root`
/// and delete leftover per-run scratch directories inside `sandbox_root`.
pub fn sweep_stale_sandbox_state(
    sandbox_root: &Path,
    extra_roots: &[&Path],
) -> Result<SandboxSweepReport> {
    let mut report = SandboxSweepReport::default();

    #[cfg(windows)]
    for root in extra_roots {
        if root.exists() {
            report.revoked_aces += windows::revoke_stale_appcontainer_aces(root)?;
        }
    }
    #[cfg(not(windows))]
    let _ = extra_roots;

    if sandbox_root.is_dir() {
        #[cfg(windows)]
        {
            report.revoked_aces += windows::revoke_stale_appcontainer_aces(sandbox_root)?;
        }
        let entries = fs::read_dir(sandbox_root).map_err(|e| {
            SovereignError::Io(format!(
                "failed scanning sandbox root '{}': {e}",
                sandbox_root.display()
            ))
        })?;
        for entry in entries {
            let entry = entry.map_err(|e| {
                SovereignError::Io(format!(
                    "failed reading sandbox entry in '{}': {e}",
                    sandbox_root.display()
                ))
            })?;
            let path = entry.path();
            #[cfg(windows)]
            if path.is_dir() {
                let _ = windows::revoke_stale_appcontainer_aces(&path);
            }
            remove_dir_all_force(&path)?;
            report.removed_entries += 1;
        }
    }

    Ok(report)
}

/// Returns the crate version (used by workspace smoke checks).
pub fn sandbox_stub_version() -> &'static str {
    env!("CARGO_PKG_VERSION")
}

/// OS-enforced process sandbox implementing [`sovereign_types::Sandbox`].
#[derive(Debug, Default, Clone, Copy)]
pub struct SovereignSandbox;

impl SovereignSandbox {
    /// Create a new [`SovereignSandbox`] instance.
    pub fn new() -> Self {
        Self
    }
}

#[async_trait]
impl Sandbox for SovereignSandbox {
    async fn run(
        &self,
        cmd: &str,
        args: &[String],
        workdir: &Path,
        limits: &SandboxLimits,
    ) -> Result<SandboxOutput> {
        if cmd.trim().is_empty() {
            return Err(SovereignError::InvalidInput(
                "sandbox command must not be empty".into(),
            ));
        }
        if workdir.as_os_str().is_empty() {
            return Err(SovereignError::InvalidInput(
                "sandbox workdir must not be empty".into(),
            ));
        }

        #[cfg(windows)]
        {
            let cmd = cmd.to_string();
            let args = args.to_vec();
            let workdir = workdir.to_path_buf();
            let limits = limits.clone();
            tokio::task::spawn_blocking(move || {
                windows::run_blocking(&cmd, &args, &workdir, &limits)
            })
            .await
            .map_err(|e| SovereignError::Internal(format!("sandbox task join failed: {e}")))?
        }

        #[cfg(target_os = "linux")]
        {
            linux::run_async(cmd, args, workdir, limits).await
        }

        #[cfg(not(any(windows, target_os = "linux")))]
        {
            let _ = (args, workdir, limits);
            Err(SovereignError::Unavailable(
                "sandbox isolation is unavailable on this OS".into(),
            ))
        }
    }
}

/// Allowed command classes for [`run_repo_command`] (`C-1` Gate G1).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RepoCommandKind {
    Cargo,
    Git,
}

impl RepoCommandKind {
    /// Per-class execution timeout (`120s` for `cargo`, `15s` for `git`).
    pub fn timeout_ms(self) -> u64 {
        match self {
            Self::Cargo => 120_000,
            Self::Git => 15_000,
        }
    }
}

const FORBIDDEN_ENV_SUBSTRINGS: &[&str] = &[
    "TOKEN",
    "KEY",
    "SECRET",
    "PASSWORD",
    "AUTH",
    "CREDENTIAL",
    "PROXY",
];

fn is_forbidden_env_name(name: &str) -> bool {
    let upper = name.to_ascii_uppercase();
    FORBIDDEN_ENV_SUBSTRINGS
        .iter()
        .any(|needle| upper.contains(needle))
}

fn is_safe_cargo_arg(arg: &str) -> bool {
    !arg.is_empty()
        && arg.bytes().all(|b| {
            b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-' | b'.' | b'=' | b'/' | b':')
        })
}

fn is_allowed_cargo_flag(arg: &str) -> bool {
    if matches!(
        arg,
        "--" | "-p"
            | "--package"
            | "-q"
            | "--quiet"
            | "-v"
            | "--verbose"
            | "--offline"
            | "--locked"
            | "--frozen"
            | "--lib"
            | "--bins"
            | "--tests"
            | "--examples"
            | "--all-targets"
            | "--workspace"
            | "--all-features"
            | "--no-default-features"
            | "--no-run"
            | "--nocapture"
            | "--exact"
            | "--ignored"
            | "--include-ignored"
            | "--no-deps"
            | "--bin"
            | "--test"
            | "--example"
            | "--features"
            | "--message-format"
            | "-j"
            | "--jobs"
            | "-D"
            | "-W"
            | "-A"
    ) {
        return true;
    }
    if let Some(rest) = arg
        .strip_prefix("--package=")
        .or_else(|| arg.strip_prefix("--bin="))
        .or_else(|| arg.strip_prefix("--test="))
        .or_else(|| arg.strip_prefix("--example="))
        .or_else(|| arg.strip_prefix("--features="))
        .or_else(|| arg.strip_prefix("--message-format="))
    {
        return !rest.is_empty() && is_safe_cargo_arg(rest);
    }
    if let Some(rest) = arg
        .strip_prefix("-j")
        .or_else(|| arg.strip_prefix("--jobs="))
    {
        return !rest.is_empty() && rest.bytes().all(|b| b.is_ascii_digit());
    }
    false
}

fn is_allowed_git_flag(arg: &str) -> bool {
    if matches!(
        arg,
        "--" | "--stat"
            | "--shortstat"
            | "--numstat"
            | "--summary"
            | "--name-only"
            | "--name-status"
            | "--oneline"
            | "--porcelain"
            | "--short"
            | "-s"
            | "--staged"
            | "--cached"
            | "--abbrev-commit"
            | "-w"
            | "--ignore-all-space"
            | "-p"
            | "-n"
    ) {
        return true;
    }
    if let Some(rest) = arg
        .strip_prefix("-n")
        .or_else(|| arg.strip_prefix("--max-count="))
        .or_else(|| arg.strip_prefix("-U"))
        .or_else(|| arg.strip_prefix("--unified="))
        .or_else(|| arg.strip_prefix("-C"))
    {
        return !rest.is_empty() && rest.bytes().all(|b| b.is_ascii_digit());
    }
    if let Some(rest) = arg.strip_prefix("--format=") {
        return !rest.is_empty()
            && rest.bytes().all(|b| {
                b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-' | b'%' | b':' | b'.')
            });
    }
    false
}

/// Normalize common bare subcommands (`["check"]` -> `["cargo", "check"]`, etc.)
/// and reject browser/localhost launch attempts up front with an actionable message
/// before `validate_repo_argv` runs.
pub fn normalize_repo_argv(argv: &[String]) -> Result<Vec<String>> {
    let Some(first) = argv.first().map(|s| s.trim()) else {
        return Ok(Vec::new());
    };
    let lower_first = first.to_ascii_lowercase();

    // Reject browser or localhost-opening invocations up front (G1/UX).
    let is_browser_launcher = matches!(
        lower_first.as_str(),
        "open" | "xdg-open" | "start" | "explorer" | "chrome" | "msedge" | "firefox" | "brave"
    );
    let has_localhost_target = argv.iter().any(|arg| {
        let low = arg.to_ascii_lowercase();
        low.contains("localhost:")
            || low.contains("127.0.0.1:")
            || low.starts_with("http://")
            || low.starts_with("https://")
    });
    if is_browser_launcher
        || (has_localhost_target && !matches!(lower_first.as_str(), "cargo" | "git"))
    {
        return Err(SovereignError::PolicyDenied(
            "policy_denied: MAOS Code cannot open a browser or launch a localhost preview window. Report the created files or build/test commands for the user to run in the built-in Terminal instead."
                .into(),
        ));
    }

    if matches!(
        lower_first.as_str(),
        "check" | "test" | "build" | "clippy" | "run"
    ) {
        let mut out = Vec::with_capacity(argv.len() + 1);
        out.push("cargo".to_owned());
        out.push(lower_first);
        out.extend(argv[1..].iter().cloned());
        return Ok(out);
    }
    if matches!(lower_first.as_str(), "status" | "diff" | "log") {
        let mut out = Vec::with_capacity(argv.len() + 1);
        out.push("git".to_owned());
        out.push(lower_first);
        out.extend(argv[1..].iter().cloned());
        return Ok(out);
    }

    Ok(argv.to_vec())
}

/// Validate `argv` against the strict `C-1` Gate G1/G2 allowlist (`cargo` / `git` only, no shell).
pub fn validate_repo_argv(argv: &[String]) -> Result<RepoCommandKind> {
    let Some(program) = argv.first().map(String::as_str) else {
        return Err(SovereignError::PolicyDenied(
            "policy_denied: command argv must not be empty".into(),
        ));
    };
    let Some(subcmd) = argv.get(1).map(String::as_str) else {
        return Err(SovereignError::PolicyDenied(format!(
            "policy_denied: command '{program}' requires an allowed subcommand"
        )));
    };

    match program {
        "cargo" => {
            if !matches!(subcmd, "check" | "test" | "build" | "clippy" | "run") {
                return Err(SovereignError::PolicyDenied(format!(
                    "policy_denied: cargo subcommand '{subcmd}' is not allowlisted"
                )));
            }
            let rest = &argv[2..];
            if rest.len() > 4 {
                return Err(SovereignError::PolicyDenied(
                    "policy_denied: cargo accepts at most 4 trailing arguments".into(),
                ));
            }
            for arg in rest {
                if !is_safe_cargo_arg(arg) {
                    return Err(SovereignError::PolicyDenied(format!(
                        "policy_denied: disallowed cargo argument '{arg}'"
                    )));
                }
                if arg == "--manifest-path"
                    || arg.starts_with("--manifest-path=")
                    || arg == "--target-dir"
                    || arg.starts_with("--target-dir=")
                    || arg.starts_with("--config")
                    || arg == "-Z"
                    || arg.starts_with("-Z")
                {
                    return Err(SovereignError::PolicyDenied(format!(
                        "policy_denied: forbidden cargo flag '{arg}'"
                    )));
                }
                if arg.starts_with('-') && !is_allowed_cargo_flag(arg) {
                    return Err(SovereignError::PolicyDenied(format!(
                        "policy_denied: cargo flag '{arg}' is not in strict allowlist"
                    )));
                }
            }
            Ok(RepoCommandKind::Cargo)
        }
        "git" => {
            if !matches!(subcmd, "status" | "diff" | "log") {
                return Err(SovereignError::PolicyDenied(format!(
                    "policy_denied: git subcommand '{subcmd}' is not allowlisted"
                )));
            }
            let rest = &argv[2..];
            if rest.len() > 6 {
                return Err(SovereignError::PolicyDenied(
                    "policy_denied: git accepts at most 6 trailing arguments".into(),
                ));
            }
            for arg in rest {
                if arg.is_empty() || arg.contains('\0') || arg.contains('\r') || arg.contains('\n')
                {
                    return Err(SovereignError::PolicyDenied(
                        "policy_denied: git argument must not be empty or contain control characters"
                            .into(),
                    ));
                }
                if arg == "--no-index" || arg.starts_with("--no-index=") {
                    return Err(SovereignError::PolicyDenied(format!(
                        "policy_denied: forbidden git flag '{arg}'"
                    )));
                }
                if arg.starts_with('-') && !is_allowed_git_flag(arg) {
                    return Err(SovereignError::PolicyDenied(format!(
                        "policy_denied: git flag '{arg}' is not in strict allowlist"
                    )));
                }
            }
            Ok(RepoCommandKind::Git)
        }
        other => Err(SovereignError::PolicyDenied(format!(
            "policy_denied: command '{other}' is not allowlisted (only cargo/git)"
        ))),
    }
}

/// Build the stripped child environment for [`run_repo_command`], filtering any secret-bearing
/// variables and passing only toolchain/OS essentials plus offline/non-interactive flags.
pub fn sanitized_repo_env() -> Vec<(String, String)> {
    let vars: Vec<(String, String)> = std::env::vars().collect();
    sanitized_repo_env_from(&vars)
}

pub fn sanitized_repo_env_from(source_vars: &[(String, String)]) -> Vec<(String, String)> {
    #[cfg(windows)]
    const ALLOWED_INHERITED: &[&str] = &[
        "PATH",
        "SYSTEMROOT",
        "SYSTEMDRIVE",
        "USERPROFILE",
        "TEMP",
        "TMP",
        "CARGO_HOME",
        "RUSTUP_HOME",
    ];
    #[cfg(not(windows))]
    const ALLOWED_INHERITED: &[&str] = &["PATH", "HOME", "TMPDIR", "CARGO_HOME", "RUSTUP_HOME"];

    let mut env_pairs = Vec::new();
    for allowed in ALLOWED_INHERITED {
        if is_forbidden_env_name(allowed) {
            continue;
        }
        if let Some((orig_k, val)) = source_vars
            .iter()
            .find(|(k, _)| k.eq_ignore_ascii_case(allowed) && !is_forbidden_env_name(k))
        {
            let key_out = if cfg!(windows) && orig_k.eq_ignore_ascii_case("SystemRoot") {
                "SystemRoot".to_owned()
            } else {
                (*allowed).to_owned()
            };
            env_pairs.push((key_out, val.clone()));
        }
    }

    env_pairs.push(("CARGO_NET_OFFLINE".to_owned(), "true".to_owned()));
    env_pairs.push(("GIT_TERMINAL_PROMPT".to_owned(), "0".to_owned()));
    env_pairs.push(("GIT_CONFIG_NOSYSTEM".to_owned(), "1".to_owned()));
    env_pairs.push((
        "GIT_CONFIG_GLOBAL".to_owned(),
        if cfg!(windows) {
            "NUL".to_owned()
        } else {
            "/dev/null".to_owned()
        },
    ));
    env_pairs
}

/// Execute an allowlisted `cargo` or `git` command directly inside `cwd` (no shell, stripped env,
/// Windows Job Object kill-on-close, 256 KiB bounded stdout/stderr, 120s cargo / 15s git timeout).
pub async fn run_repo_command(argv: &[String], cwd: &Path) -> Result<SandboxOutput> {
    let kind = validate_repo_argv(argv)?;
    if cwd.as_os_str().is_empty() || !cwd.is_dir() {
        return Err(SovereignError::InvalidInput(format!(
            "repo command cwd '{}' is not an existing directory",
            cwd.display()
        )));
    }
    let limits = SandboxLimits {
        timeout_ms: kind.timeout_ms(),
        ..SandboxLimits::default()
    };
    run_repo_command_with_limits(argv, cwd, &limits).await
}

async fn run_repo_command_with_limits(
    argv: &[String],
    cwd: &Path,
    limits: &SandboxLimits,
) -> Result<SandboxOutput> {
    let argv = argv.to_vec();
    let cwd = cwd.to_path_buf();
    let env_pairs = sanitized_repo_env();
    let limits = limits.clone();

    #[cfg(windows)]
    {
        tokio::task::spawn_blocking(move || {
            windows::run_repo_command_blocking(&argv, &cwd, &env_pairs, &limits)
        })
        .await
        .map_err(|e| SovereignError::Internal(format!("repo command task join failed: {e}")))?
    }

    #[cfg(not(windows))]
    {
        tokio::task::spawn_blocking(move || {
            run_repo_command_unix_blocking(&argv, &cwd, &env_pairs, &limits)
        })
        .await
        .map_err(|e| SovereignError::Internal(format!("repo command task join failed: {e}")))?
    }
}

#[cfg(not(windows))]
fn run_repo_command_unix_blocking(
    argv: &[String],
    cwd: &Path,
    env_pairs: &[(String, String)],
    limits: &SandboxLimits,
) -> Result<SandboxOutput> {
    use std::time::{Duration, Instant};

    let mut cmd = std::process::Command::new(&argv[0]);
    cmd.args(&argv[1..])
        .current_dir(cwd)
        .env_clear()
        .envs(env_pairs.iter().map(|(k, v)| (k.as_str(), v.as_str())))
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped());

    let mut child = cmd.spawn().map_err(|e| {
        SovereignError::Io(format!("failed spawning repo command '{}': {e}", argv[0]))
    })?;
    let stdout_pipe = child
        .stdout
        .take()
        .ok_or_else(|| SovereignError::Internal("repo command stdout pipe missing".into()))?;
    let stderr_pipe = child
        .stderr
        .take()
        .ok_or_else(|| SovereignError::Internal("repo command stderr pipe missing".into()))?;
    let max_out = limits.max_output_bytes;
    let stdout_thread = std::thread::spawn(move || read_pipe_bounded(stdout_pipe, max_out));
    let stderr_thread = std::thread::spawn(move || read_pipe_bounded(stderr_pipe, max_out));

    let deadline = Instant::now() + Duration::from_millis(limits.timeout_ms);
    let mut timed_out = false;
    let exit_code = loop {
        match child.try_wait() {
            Ok(Some(status)) => break status.code().unwrap_or(-1),
            Ok(None) => {
                if Instant::now() >= deadline {
                    timed_out = true;
                    let _ = child.kill();
                    let _ = child.wait();
                    break -1;
                }
                std::thread::sleep(Duration::from_millis(15));
            }
            Err(e) => {
                let _ = child.kill();
                let _ = child.wait();
                return Err(SovereignError::Io(format!(
                    "failed polling repo command '{}': {e}",
                    argv[0]
                )));
            }
        }
    };

    let stdout = stdout_thread
        .join()
        .map_err(|_| SovereignError::Internal("stdout reader thread panicked".into()))?
        .map_err(|e| SovereignError::Io(format!("stdout pipe read failed: {e}")))?;
    let stderr = stderr_thread
        .join()
        .map_err(|_| SovereignError::Internal("stderr reader thread panicked".into()))?
        .map_err(|e| SovereignError::Io(format!("stderr pipe read failed: {e}")))?;

    Ok(SandboxOutput {
        exit_code,
        stdout,
        stderr,
        timed_out,
        isolation_tier: "repo_process".into(),
    })
}

/// Quote a single argument according to Win32 `CommandLineToArgvW` / MSVCRT rules.
#[cfg_attr(not(windows), allow(dead_code))]
pub(crate) fn quote_win32_arg(arg: &str) -> String {
    if !arg.is_empty()
        && !arg
            .chars()
            .any(|c| c == ' ' || c == '\t' || c == '"' || c == '\n' || c == '\r')
    {
        return arg.to_string();
    }

    let mut out = String::with_capacity(arg.len() + 2);
    out.push('"');
    let mut backslashes = 0usize;
    for ch in arg.chars() {
        if ch == '\\' {
            backslashes += 1;
        } else if ch == '"' {
            for _ in 0..(backslashes * 2 + 1) {
                out.push('\\');
            }
            out.push('"');
            backslashes = 0;
        } else {
            for _ in 0..backslashes {
                out.push('\\');
            }
            backslashes = 0;
            out.push(ch);
        }
    }
    for _ in 0..(backslashes * 2) {
        out.push('\\');
    }
    out.push('"');
    out
}

/// Build a properly quoted Win32 command line from `cmd` and `args`.
#[cfg_attr(not(windows), allow(dead_code))]
pub(crate) fn build_win32_cmdline(cmd: &str, args: &[String]) -> String {
    let mut parts = Vec::with_capacity(1 + args.len());
    parts.push(quote_win32_arg(cmd));
    for arg in args {
        parts.push(quote_win32_arg(arg));
    }
    parts.join(" ")
}

/// Decode captured bytes into UTF-8 lossily, guaranteed `<= max_bytes` in UTF-8 byte length.
#[cfg_attr(not(any(windows, target_os = "linux")), allow(dead_code))]
pub(crate) fn decode_bounded_utf8(bytes: &[u8], max_bytes: usize) -> String {
    if max_bytes == 0 || bytes.is_empty() {
        return String::new();
    }
    let slice = &bytes[..bytes.len().min(max_bytes)];
    let mut s = String::from_utf8_lossy(slice).into_owned();
    if s.len() > max_bytes {
        let mut end = max_bytes;
        while end > 0 && !s.is_char_boundary(end) {
            end -= 1;
        }
        s.truncate(end);
    }
    s
}

/// Drain a synchronous reader to EOF while retaining at most `max_bytes`.
#[cfg_attr(not(windows), allow(dead_code))]
pub(crate) fn read_pipe_bounded<R: Read>(
    mut reader: R,
    max_bytes: usize,
) -> std::io::Result<String> {
    let mut captured = Vec::with_capacity(max_bytes.min(8192));
    let mut chunk = [0u8; 4096];
    loop {
        let n = reader.read(&mut chunk)?;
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

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Cursor;

    #[test]
    fn stub_version_non_empty() {
        assert!(!sandbox_stub_version().is_empty());
    }

    #[test]
    fn win32_arg_quoting_handles_spaces_quotes_and_backslashes() {
        assert_eq!(quote_win32_arg("plain"), "plain");
        assert_eq!(quote_win32_arg(""), "\"\"");
        assert_eq!(
            quote_win32_arg(r"C:\space dir\probe.exe"),
            r#""C:\space dir\probe.exe""#
        );
        assert_eq!(quote_win32_arg(r#"say "hi""#), r#""say \"hi\"""#);
        assert_eq!(quote_win32_arg(r#"a\"b"#), r#""a\\\"b""#);
        assert_eq!(
            quote_win32_arg(r"C:\trailing space\"),
            r#""C:\trailing space\\""#
        );
    }

    #[test]
    fn win32_cmdline_joins_quoted_args() {
        let cmdline = build_win32_cmdline(
            r"C:\space dir\tool.exe",
            &["--flag".into(), "hello world".into(), r#"x"y"#.into()],
        );
        assert_eq!(
            cmdline,
            r#""C:\space dir\tool.exe" --flag "hello world" "x\"y""#
        );
    }

    #[test]
    fn bounded_pipe_reader_caps_output_and_preserves_utf8() {
        let data = "héllo ".repeat(100);
        let out = read_pipe_bounded(Cursor::new(data.as_bytes()), 10).unwrap();
        assert!(out.len() <= 10);
        assert!(out.starts_with("héllo"));
        assert_eq!(read_pipe_bounded(Cursor::new(b"abc"), 0).unwrap(), "");
    }

    #[test]
    fn validate_repo_argv_enforces_strict_cargo_and_git_allowlist() {
        let s = |v: &[&str]| v.iter().map(|x| (*x).to_owned()).collect::<Vec<_>>();

        assert_eq!(
            validate_repo_argv(&s(&["cargo", "test", "--offline", "-q"])).unwrap(),
            RepoCommandKind::Cargo
        );
        assert_eq!(
            validate_repo_argv(&s(&["cargo", "check", "-p", "foo"])).unwrap(),
            RepoCommandKind::Cargo
        );
        assert_eq!(
            validate_repo_argv(&s(&[
                "cargo",
                "check",
                "--frozen",
                "--locked",
                "--offline",
                "--message-format=json"
            ]))
            .unwrap(),
            RepoCommandKind::Cargo
        );
        assert_eq!(
            validate_repo_argv(&s(&["git", "status", "--short"])).unwrap(),
            RepoCommandKind::Git
        );
        assert_eq!(
            validate_repo_argv(&s(&["git", "diff", "--cached"])).unwrap(),
            RepoCommandKind::Git
        );
        assert_eq!(
            validate_repo_argv(&s(&["git", "diff", "--stat", "-U3", "--", "src/lib.rs"])).unwrap(),
            RepoCommandKind::Git
        );
        assert_eq!(
            validate_repo_argv(&s(&["git", "log", "-n", "5"])).unwrap(),
            RepoCommandKind::Git
        );
        assert_eq!(
            validate_repo_argv(&s(&["git", "log", "-n5", "--oneline", "--format=%h"])).unwrap(),
            RepoCommandKind::Git
        );

        for rejected in [
            &[][..],
            &["cmd", "/c", "dir"],
            &["sh", "-c", "ls"],
            &["cargo", "install", "foo"],
            &["cargo", "check", "--manifest-path", "../Cargo.toml"],
            &["cargo", "check", "--manifest-path=../Cargo.toml"],
            &["cargo", "check", "--manifest-p=../Cargo.toml"],
            &["cargo", "check", "--target-dir", "C:/tmp"],
            &["cargo", "check", "--target-d=C:/tmp"],
            &["cargo", "check", "--config", "net.offline=false"],
            &["cargo", "check", "--config=net.offline=false"],
            &["cargo", "check", "--con=net.offline=false"],
            &["cargo", "check", "-Z", "unstable-options"],
            &["cargo", "test", "a", "b", "c", "d", "e"],
            &["cargo", "test", "bad arg"],
            &["git", "push"],
            &["git", "diff", "--no-index", "/etc/hostname", "/dev/null"],
            &["git", "diff", "--no-index=1", "a", "b"],
            &["git", "diff", "--no-in", "a", "b"],
            &["git", "diff", "--out=/tmp/x"],
            &["git", "diff", "--out", "/tmp/x"],
            &["git", "status", "--con", "a.b=c"],
            &["git", "log", "--git-d=/tmp"],
            &["git", "status", "--work-t=/tmp"],
            &["git", "diff", "--exec-p=/tmp"],
            &["git", "log", "--upl=/tmp"],
            &["git", "log", "--format=%h && rm -rf /"],
            &["git", "log", "-nfoo"],
            &["git", "status", "-c", "core.fsmonitor=evil"],
            &["git", "status", "-ccore.fsmonitor=evil"],
            &["git", "diff", "--exec-path=/tmp"],
            &["git", "log", "--git-dir=/tmp/.git"],
            &["git", "status", "--work-tree=/tmp"],
            &["git", "diff", "--output=/tmp/out"],
        ] {
            let err = validate_repo_argv(&s(rejected)).unwrap_err();
            assert!(
                matches!(err, SovereignError::PolicyDenied(_)),
                "expected PolicyDenied for {rejected:?}, got {err:?}"
            );
        }
    }

    #[test]
    fn sanitized_repo_env_strips_secrets_and_proxies() {
        let source = vec![
            ("PATH".to_owned(), "C:\\bin".to_owned()),
            ("SYSTEMROOT".to_owned(), "C:\\Windows".to_owned()),
            ("USERPROFILE".to_owned(), "C:\\Users\\dev".to_owned()),
            ("TEMP".to_owned(), "C:\\Temp".to_owned()),
            ("TMP".to_owned(), "C:\\Temp".to_owned()),
            ("CARGO_HOME".to_owned(), "C:\\Cargo".to_owned()),
            ("RUSTUP_HOME".to_owned(), "C:\\Rustup".to_owned()),
            ("AWS_SECRET_ACCESS_KEY".to_owned(), "secret1".to_owned()),
            ("GITHUB_TOKEN".to_owned(), "tok1".to_owned()),
            ("HTTP_PROXY".to_owned(), "http://proxy:8080".to_owned()),
            ("DB_PASSWORD".to_owned(), "pw1".to_owned()),
            ("AUTH_HEADER".to_owned(), "Bearer xyz".to_owned()),
            ("API_CREDENTIAL".to_owned(), "cred1".to_owned()),
            ("CUSTOM_KEY_ID".to_owned(), "k1".to_owned()),
        ];
        let clean = sanitized_repo_env_from(&source);
        for (k, _) in &clean {
            let up = k.to_ascii_uppercase();
            assert!(!up.contains("TOKEN"));
            assert!(!up.contains("KEY"));
            assert!(!up.contains("SECRET"));
            assert!(!up.contains("PASSWORD"));
            assert!(!up.contains("AUTH"));
            assert!(!up.contains("CREDENTIAL"));
            assert!(!up.contains("PROXY"));
        }
        assert!(clean
            .iter()
            .any(|(k, v)| k == "CARGO_NET_OFFLINE" && v == "true"));
        assert!(clean
            .iter()
            .any(|(k, v)| k == "GIT_TERMINAL_PROMPT" && v == "0"));
        assert!(clean
            .iter()
            .any(|(k, v)| k == "GIT_CONFIG_NOSYSTEM" && v == "1"));
    }

    #[tokio::test]
    async fn run_repo_command_executes_git_status_and_rejects_disallowed_argv() {
        let dir = std::env::temp_dir().join(format!(
            "sovereign_repo_cmd_test_{}_{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap_or_default()
                .as_nanos()
        ));
        std::fs::create_dir_all(&dir).unwrap();

        let denied = run_repo_command(&["cmd".to_owned(), "/c".to_owned()], &dir)
            .await
            .unwrap_err();
        assert!(matches!(denied, SovereignError::PolicyDenied(_)));

        let init = std::process::Command::new("git")
            .args(["init", "-q"])
            .current_dir(&dir)
            .status();
        if let Ok(status) = init {
            if status.success() {
                std::fs::write(dir.join("hello.txt"), "hi\n").unwrap();
                let out = run_repo_command(&["git".to_owned(), "status".to_owned(), "--short".to_owned()], &dir)
                    .await
                    .unwrap();
                assert_eq!(out.exit_code, 0);
                assert!(!out.timed_out);
                assert!(out.stdout.contains("hello.txt"));
            }
        }

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn validate_repo_argv_allows_cargo_run() {
        assert_eq!(
            validate_repo_argv(&["cargo".to_owned(), "run".to_owned()]).unwrap(),
            RepoCommandKind::Cargo
        );
    }
}
