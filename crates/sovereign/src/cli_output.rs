//! Shared terminal output contracts for CLI and TUI frontends.
//!
//! Centralizes exit codes (`docs/ring/CLI.md` L8), versioned NDJSON/JSON envelopes,
//! terminal capability detection (`NO_COLOR`, `NO_UNICODE`, ASCII locales),
//! and untrusted-text sanitization (CSI, OSC, C1, control, and bidi overrides).

use serde::{Deserialize, Serialize};
use std::io::IsTerminal;
use std::process::ExitCode;

pub const ENVELOPE_VERSION: u8 = 1;

/// Process completed cleanly (or dry-run / `--no-wait` / query succeeded).
pub const EXIT_OK: u8 = 0;
/// Runtime failure, failed run, or terminal error event.
pub const EXIT_FAILED: u8 = 1;
/// Usage error, disabled subsystem, unreachable daemon (`--connect-only`), or missing LLM.
pub const EXIT_USAGE: u8 = 2;
/// Run ended `partial` (denied, skipped, or non-TTY fail-closed approval).
pub const EXIT_PARTIAL: u8 = 3;
/// Cancelled by user (`Ctrl+C` / `SIGINT`).
pub const EXIT_CANCELLED: u8 = 130;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CliExit {
    Ok,
    Failed,
    Usage,
    Partial,
    Cancelled,
}

impl CliExit {
    pub const fn code(self) -> u8 {
        match self {
            Self::Ok => EXIT_OK,
            Self::Failed => EXIT_FAILED,
            Self::Usage => EXIT_USAGE,
            Self::Partial => EXIT_PARTIAL,
            Self::Cancelled => EXIT_CANCELLED,
        }
    }

    pub fn to_exit_code(self) -> ExitCode {
        ExitCode::from(self.code())
    }

    pub fn from_ring_status(status: &str) -> Self {
        match status.trim().to_ascii_lowercase().as_str() {
            "completed" | "dry_run" => Self::Ok,
            "partial" => Self::Partial,
            "cancelled" => Self::Cancelled,
            _ => Self::Failed,
        }
    }

    pub fn from_dive_status(status: &str) -> Self {
        match status.trim().to_ascii_lowercase().as_str() {
            "done" => Self::Ok,
            "done_unverified" => Self::Partial,
            "stopped" => Self::Cancelled,
            _ => Self::Failed,
        }
    }
}

impl From<CliExit> for ExitCode {
    fn from(value: CliExit) -> Self {
        value.to_exit_code()
    }
}

/// Output mode separating single-object JSON from streaming NDJSON lines.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum OutputMode {
    #[default]
    Human,
    /// Single JSON object printed on stdout; diagnostics stay on stderr.
    Json,
    /// Newline-delimited versioned event stream (`{"v":1,"seq":...,"event":...,"data":...}`).
    Ndjson,
}

impl OutputMode {
    pub const fn from_json_flag(json: bool) -> Self {
        if json {
            Self::Json
        } else {
            Self::Human
        }
    }

    pub const fn is_machine(self) -> bool {
        matches!(self, Self::Json | Self::Ndjson)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TerminalCapabilities {
    pub stdin_tty: bool,
    pub stdout_tty: bool,
    pub stderr_tty: bool,
    pub color: bool,
    pub unicode: bool,
}

impl TerminalCapabilities {
    pub fn detect() -> Self {
        let stdin_tty = std::io::stdin().is_terminal();
        let stdout_tty = std::io::stdout().is_terminal();
        let stderr_tty = std::io::stderr().is_terminal();
        let color_supported = console::Term::stdout().features().colors_supported();
        // Per https://no-color.org/: NO_COLOR disables color only when present and non-empty.
        let no_color = std::env::var_os("NO_COLOR").is_some_and(|v| !v.is_empty());
        let lc_all = std::env::var("LC_ALL").unwrap_or_default();
        let lc_ctype = std::env::var("LC_CTYPE").unwrap_or_default();
        let lang = std::env::var("LANG").unwrap_or_default();
        Self::from_env_and_tty(
            stdin_tty,
            stdout_tty,
            stderr_tty,
            color_supported,
            no_color,
            &std::env::var("NO_UNICODE").unwrap_or_default(),
            effective_locale(&lc_all, &lc_ctype, &lang),
        )
    }

    pub fn from_env_and_tty(
        stdin_tty: bool,
        stdout_tty: bool,
        stderr_tty: bool,
        color_supported: bool,
        no_color: bool,
        no_unicode_raw: &str,
        locale: &str,
    ) -> Self {
        let lang = locale.trim().to_ascii_uppercase();
        let ascii_locale = lang == "C"
            || lang.starts_with("C.")
            || lang == "POSIX"
            || lang.starts_with("POSIX.")
            || lang.contains("US-ASCII")
            || lang.contains("ANSI_X3.4");
        let no_unicode = matches!(
            no_unicode_raw.trim().to_ascii_lowercase().as_str(),
            "1" | "true" | "yes" | "on"
        ) || ascii_locale;
        Self {
            stdin_tty,
            stdout_tty,
            stderr_tty,
            color: stdout_tty && color_supported && !no_color,
            unicode: !no_unicode,
        }
    }
}

/// Resolve active POSIX locale following precedence `LC_ALL` > `LC_CTYPE` > `LANG`.
pub fn effective_locale<'a>(lc_all: &'a str, lc_ctype: &'a str, lang: &'a str) -> &'a str {
    for candidate in [lc_all, lc_ctype, lang] {
        let trimmed = candidate.trim();
        if !trimmed.is_empty() {
            return trimmed;
        }
    }
    ""
}

/// Versioned NDJSON streaming envelope (`v = 1`, stdout-only data contract).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct NdjsonEvent<T> {
    #[serde(default = "default_envelope_version")]
    pub v: u8,
    pub seq: Option<i64>,
    pub event: String,
    pub data: T,
}

const fn default_envelope_version() -> u8 {
    ENVELOPE_VERSION
}

impl<T: Serialize> NdjsonEvent<T> {
    pub fn new(seq: Option<i64>, event: impl Into<String>, data: T) -> Self {
        Self {
            v: ENVELOPE_VERSION,
            seq,
            event: event.into(),
            data,
        }
    }

    pub fn to_json_line(&self) -> Result<String, serde_json::Error> {
        serde_json::to_string(self)
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct JsonErrorDetail {
    pub code: String,
    pub message: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub status: Option<u16>,
}

/// Versioned error envelope: `{"v":1,"ok":false,"error":{...}}`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct JsonErrorEnvelope {
    #[serde(default = "default_envelope_version")]
    pub v: u8,
    pub ok: bool,
    pub error: JsonErrorDetail,
}

impl JsonErrorEnvelope {
    pub fn new(code: impl Into<String>, message: impl Into<String>, status: Option<u16>) -> Self {
        Self {
            v: ENVELOPE_VERSION,
            ok: false,
            error: JsonErrorDetail {
                code: code.into(),
                message: message.into(),
                status,
            },
        }
    }

    pub fn to_json_line(&self) -> Result<String, serde_json::Error> {
        serde_json::to_string(self)
    }
}

/// Strip ESC sequences (CSI, OSC, DCS/APC/PM), C0/C1 controls, and bidi overrides
/// from untrusted single-line strings before terminal rendering.
pub fn sanitize_terminal_text(raw: &str) -> String {
    sanitize_impl(raw, false)
}

/// Same as [`sanitize_terminal_text`], but preserves `\n` line breaks.
pub fn sanitize_multiline_text(raw: &str) -> String {
    sanitize_impl(raw, true)
}

fn sanitize_impl(raw: &str, keep_newlines: bool) -> String {
    let pre = strip_osc_and_string_escapes(raw);
    let stripped = console::strip_ansi_codes(&pre);
    let mut out = String::with_capacity(stripped.len());
    for ch in stripped.chars() {
        match ch {
            '\n' if keep_newlines => out.push('\n'),
            '\n' => out.push(' '),
            '\r' if keep_newlines => {}
            '\r' => out.push(' '),
            '\t' if keep_newlines => out.push_str("  "),
            '\t' => out.push(' '),
            c if is_unsafe_terminal_char(c) => {}
            c => out.push(c),
        }
    }
    out
}

/// Explicitly remove OSC (`ESC ] ... BEL|ST`), DCS (`ESC P`), SOS (`ESC X`),
/// PM (`ESC ^`), APC (`ESC _`), and 8-bit C1 string introducers (`0x90`, `0x98`, `0x9D..=0x9F`).
fn strip_osc_and_string_escapes(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len());
    let mut iter = raw.chars().peekable();
    while let Some(ch) = iter.next() {
        if ch == '\x1b' {
            match iter.peek().copied() {
                Some(']' | 'P' | 'X' | '^' | '_') => {
                    iter.next();
                    while let Some(inner) = iter.next() {
                        if inner == '\x07' || inner == '\u{009C}' {
                            break;
                        }
                        if inner == '\x1b' && iter.peek() == Some(&'\\') {
                            iter.next();
                            break;
                        }
                    }
                    continue;
                }
                // ISO 2022 charset designation sequences (e.g. ESC ( 0, ESC ) B).
                Some('(' | ')' | '*' | '+' | '-' | '.' | '/') => {
                    iter.next();
                    iter.next();
                    continue;
                }
                // Two-character ESC controls (RIS ESC c, keypad ESC =/>, save/restore ESC 7/8, etc.).
                Some('c' | '=' | '>' | '7' | '8' | 'D' | 'E' | 'H' | 'M' | 'N' | 'O') => {
                    iter.next();
                    continue;
                }
                _ => out.push(ch),
            }
        } else if ch == '\u{009B}' {
            // 8-bit C1 CSI sequence ends at final byte 0x40..=0x7E.
            for inner in iter.by_ref() {
                if matches!(inner as u32, 0x40..=0x7E) {
                    break;
                }
            }
        } else if matches!(
            ch,
            '\u{0090}' | '\u{0098}' | '\u{009D}' | '\u{009E}' | '\u{009F}'
        ) {
            while let Some(inner) = iter.next() {
                if inner == '\x07' || inner == '\u{009C}' {
                    break;
                }
                if inner == '\x1b' && iter.peek() == Some(&'\\') {
                    iter.next();
                    break;
                }
            }
        } else {
            out.push(ch);
        }
    }
    out
}

fn is_unsafe_terminal_char(ch: char) -> bool {
    ch.is_control()
        || matches!(
            ch,
            '\u{0080}'..='\u{009F}'
                | '\u{202A}'..='\u{202E}'
                | '\u{2066}'..='\u{2069}'
                | '\u{061C}'
                | '\u{200E}'
                | '\u{200F}'
        )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn exit_codes_match_cli_contract() {
        assert_eq!(CliExit::Ok.code(), 0);
        assert_eq!(CliExit::Failed.code(), 1);
        assert_eq!(CliExit::Usage.code(), 2);
        assert_eq!(CliExit::Partial.code(), 3);
        assert_eq!(CliExit::Cancelled.code(), 130);
        assert_eq!(CliExit::from_ring_status("completed"), CliExit::Ok);
        assert_eq!(CliExit::from_ring_status("partial"), CliExit::Partial);
        assert_eq!(CliExit::from_ring_status("cancelled"), CliExit::Cancelled);
        assert_eq!(CliExit::from_ring_status("failed"), CliExit::Failed);
        assert_eq!(CliExit::from_dive_status("done"), CliExit::Ok);
        assert_eq!(CliExit::from_dive_status("done_unverified"), CliExit::Partial);
        assert_eq!(CliExit::from_dive_status("stopped"), CliExit::Cancelled);
        assert_eq!(CliExit::from_dive_status("stuck"), CliExit::Failed);
    }

    #[test]
    fn capabilities_honor_no_color_and_ascii_locale() {
        let caps = TerminalCapabilities::from_env_and_tty(true, true, true, true, true, "", "en_US.UTF-8");
        assert!(!caps.color);
        assert!(caps.unicode);

        let ascii = TerminalCapabilities::from_env_and_tty(true, true, true, true, false, "", "C");
        assert!(ascii.color);
        assert!(!ascii.unicode);

        let opt_out = TerminalCapabilities::from_env_and_tty(true, false, true, true, false, "1", "en_US.UTF-8");
        assert!(!opt_out.color);
        assert!(!opt_out.unicode);

        // LC_ALL=C overrides LANG=en_US.UTF-8.
        let eff = effective_locale("C", "", "en_US.UTF-8");
        assert_eq!(eff, "C");
        let overridden = TerminalCapabilities::from_env_and_tty(true, true, true, true, false, "", eff);
        assert!(!overridden.unicode);
        // Empty NO_COLOR does not disable color.
        assert_eq!(effective_locale("", "POSIX.UTF-8", "en_US.UTF-8"), "POSIX.UTF-8");
        assert_eq!(effective_locale("", "", "en_US.UTF-8"), "en_US.UTF-8");
    }

    #[test]
    fn sanitize_strips_csi_osc_c1_dcs_and_bidi_spoofing() {
        let evil = "ok\x1b[31mRED\x1b[0m\x1b]8;;https://evil.invalid\x07link\x1b]0;spoof\x1b\\\x1bPdcs\x1b\\\u{009D}0;c1\u{009C}\u{009B}31m\x07\u{202E}txt.exe\nline2\t!";
        assert_eq!(sanitize_terminal_text(evil), "okREDlinktxt.exe line2 !");
        assert_eq!(sanitize_multiline_text(evil), "okREDlinktxt.exe\nline2  !");
        let extra = "a\x1bc\x1b(0\x1b=\x1b7\x1b8\x1bM\u{061C}b\x1b]0;unterminated";
        assert_eq!(sanitize_terminal_text(extra), "ab");
    }

    #[test]
    fn ndjson_and_error_envelopes_are_versioned() {
        let ev = NdjsonEvent::new(Some(7), "step_result", serde_json::json!({ "ok": true }));
        let parsed: serde_json::Value = serde_json::from_str(&ev.to_json_line().unwrap()).unwrap();
        assert_eq!(parsed["v"], 1);
        assert_eq!(parsed["seq"], 7);
        assert_eq!(parsed["event"], "step_result");
        assert_eq!(parsed["data"]["ok"], true);

        let err = JsonErrorEnvelope::new("ring_disabled", "disabled", Some(404));
        let err_json: serde_json::Value = serde_json::from_str(&err.to_json_line().unwrap()).unwrap();
        assert_eq!(err_json["v"], 1);
        assert_eq!(err_json["ok"], false);
        assert_eq!(err_json["error"]["code"], "ring_disabled");
        assert_eq!(err_json["error"]["status"], 404);
    }
}
