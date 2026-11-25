//! Isolated code execution sandbox (Windows AppContainer + JobObject, Linux bwrap).
//! INGEST implements I4 in this crate.

#[cfg(windows)]
mod windows;

#[cfg(target_os = "linux")]
mod linux;

use async_trait::async_trait;
use sovereign_types::{Result, Sandbox, SandboxLimits, SandboxOutput, SovereignError};
use std::io::Read;
use std::path::Path;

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
}
