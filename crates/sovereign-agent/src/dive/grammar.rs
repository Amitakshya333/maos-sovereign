// Copyright (c) 2026 The OpenSkyDrive contributors
// Licensed under the MIT License OR Apache-2.0 (see LICENSE-MIT/LICENSE-APACHE in upstream repository).
// ported from OpenSkyDrive/openskydrive@89050aa5878e8e5ff7879b233f4b4928f24fa69e:crates/osd-command/src/parse.rs
// Leniency adapted from walidboulanouar/freefall@67d375713405aab12cea4bc5eadab121d822af71:src/freefall/commands.py (MIT).

//! Tolerant line-command parser for MAOS Dive v1 grammar (`CONTRACTS.md` §2).

use sovereign_dive::{ClickButton, Command, OpenTarget, ScrollDir, ScrollTarget, MAX_WAIT_MS};

pub const MAX_COMMANDS_PER_REPLY: usize = 6;
const MAX_COORD: i32 = 100_000;
const MAX_SCROLL_AMOUNT: u32 = 50;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LineParse {
    Command(Command),
    Prose(String),
    Empty,
    Rejected { raw: String, reason: String },
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ParsedReply {
    pub commands: Vec<Command>,
    pub prose: Vec<String>,
    pub rejected: Vec<(String, String)>,
    pub dropped_truncated: Option<String>,
}

fn normalize_smart_quotes(s: &str) -> String {
    s.chars()
        .map(|c| match c {
            '\u{201C}' | '\u{201D}' | '\u{201E}' => '"',
            '\u{2018}' | '\u{2019}' => '\'',
            other => other,
        })
        .collect()
}

fn strip_line_chrome(raw: &str) -> String {
    let smart = normalize_smart_quotes(raw);
    let mut s = smart.trim();

    // Strip leading markdown bullets or numbering (`- `, `* `, `• `, `> `, `1. `, `2) `).
    for prefix in ["- ", "* ", "• ", "> "] {
        if let Some(rest) = s.strip_prefix(prefix) {
            s = rest.trim_start();
            break;
        }
    }
    let digits_len = s.bytes().take_while(|b| b.is_ascii_digit()).count();
    if digits_len > 0 {
        let after = &s[digits_len..];
        if let Some(rest) = after
            .strip_prefix(". ")
            .or_else(|| after.strip_prefix(") "))
        {
            s = rest.trim_start();
        }
    }

    // Strip wrapping backticks (`press #1` -> press #1).
    let s = s.trim_matches('`').trim();

    // Rewrite `click(10, 20) double` -> `click 10 20 double`.
    if let Some(open_idx) = s.find('(') {
        let verb = &s[..open_idx];
        if !verb.is_empty() && verb.bytes().all(|b| b.is_ascii_alphabetic() || b == b'_') {
            if let Some(close_rel) = s[open_idx + 1..].find(')') {
                let inner = &s[open_idx + 1..open_idx + 1 + close_rel];
                let tail = s[open_idx + 1 + close_rel + 1..]
                    .trim()
                    .trim_end_matches(';');
                let args = inner.replace(',', " ");
                return if tail.is_empty() {
                    format!("{verb} {args}")
                } else {
                    format!("{verb} {args} {tail}")
                };
            }
        }
    }
    s.to_string()
}

fn unquote_string(input: &str) -> Option<(String, &str)> {
    let s = input.trim_start();
    let quote = s.chars().next()?;
    if quote != '"' && quote != '\'' {
        return None;
    }
    let mut out = String::new();
    let mut chars = s[quote.len_utf8()..].char_indices();
    while let Some((idx, ch)) = chars.next() {
        if ch == '\\' {
            if let Some((_, next)) = chars.next() {
                match next {
                    'n' => out.push('\n'),
                    't' => out.push('\t'),
                    'r' => out.push('\r'),
                    '"' => out.push('"'),
                    '\'' => out.push('\''),
                    '\\' => out.push('\\'),
                    other => {
                        out.push('\\');
                        out.push(other);
                    }
                }
            } else {
                return None;
            }
        } else if ch == quote {
            let rest = &s[quote.len_utf8() + idx + ch.len_utf8()..];
            return Some((out, rest.trim()));
        } else {
            out.push(ch);
        }
    }
    None
}

fn parse_element_id(tok: &str) -> Option<u32> {
    let num = tok.strip_prefix('#')?;
    let id: u32 = num.parse().ok()?;
    (id > 0 && id <= 100_000).then_some(id)
}

fn parse_coord(tok: &str) -> Option<i32> {
    let cleaned = tok.trim_matches(',');
    let v: f64 = cleaned.parse().ok()?;
    if !v.is_finite() || v.abs() > MAX_COORD as f64 {
        return None;
    }
    Some(v.round() as i32)
}

fn tokenize_args(rest: &str) -> Vec<&str> {
    rest.split(|c: char| c.is_whitespace() || c == ',')
        .filter(|t| !t.is_empty())
        .collect()
}

fn parse_open_target(raw: &str) -> Result<OpenTarget, String> {
    let target = raw.trim();
    if target.is_empty() {
        return Err("open requires an app name or http(s) URL".into());
    }
    let lower = target.to_ascii_lowercase();
    if lower.starts_with("http://") || lower.starts_with("https://") {
        return Ok(OpenTarget::Url {
            url: target.to_string(),
        });
    }
    // Reject any other explicit URI scheme (`javascript:`, `file:`, `data:`, etc.).
    if let Some(colon) = target.find(':') {
        let prefix = &target[..colon];
        if !prefix.is_empty()
            && prefix
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b == b'+' || b == b'-' || b == b'.')
            && colon + 1 < target.len()
        {
            return Err(format!("unsupported URL scheme in `{target}`"));
        }
    }
    Ok(OpenTarget::App {
        name: target.to_string(),
    })
}

fn parse_quoted_or_tail(rest: &str) -> Option<String> {
    let r = rest.trim();
    if r.is_empty() {
        return None;
    }
    if r.starts_with('"') || r.starts_with('\'') {
        unquote_string(r).map(|(s, _)| s)
    } else {
        Some(r.to_string())
    }
}

/// Parse one line according to the frozen Dive v1 grammar.
pub fn parse_line(raw: &str) -> LineParse {
    let trimmed = raw.trim();
    if trimmed.is_empty() || trimmed.starts_with("```") {
        return LineParse::Empty;
    }
    let cleaned = strip_line_chrome(trimmed);
    if cleaned.is_empty() {
        return LineParse::Empty;
    }
    let (verb_raw, raw_rest) = cleaned
        .split_once(char::is_whitespace)
        .unwrap_or((cleaned.as_str(), ""));
    let verb = verb_raw.to_ascii_lowercase();
    let rest = raw_rest.trim();
    let reject = |reason: &str| LineParse::Rejected {
        raw: raw.trim().to_string(),
        reason: reason.to_string(),
    };

    match verb.as_str() {
        "press" => {
            let toks = tokenize_args(rest);
            match toks.first().and_then(|t| parse_element_id(t)) {
                Some(id) => LineParse::Command(Command::Press { target_el: id }),
                None => reject("expected `press #N`"),
            }
        }
        "focus" => {
            let toks = tokenize_args(rest);
            match toks.first().and_then(|t| parse_element_id(t)) {
                Some(id) => LineParse::Command(Command::Focus { target_el: id }),
                None => reject("expected `focus #N`"),
            }
        }
        "type" => {
            if rest.starts_with('#') {
                let Some((el_tok, after_el)) = rest.split_once(char::is_whitespace) else {
                    return reject("expected `type #N \"text\"`");
                };
                let Some(id) = parse_element_id(el_tok) else {
                    return reject("invalid element id in `type #N`");
                };
                match parse_quoted_or_tail(after_el) {
                    Some(text) => LineParse::Command(Command::TypeEl {
                        target_el: id,
                        text,
                    }),
                    None => reject("unterminated string in `type #N`"),
                }
            } else {
                match parse_quoted_or_tail(rest) {
                    Some(text) => LineParse::Command(Command::TypeText { text }),
                    None => reject("expected `type \"text\"`"),
                }
            }
        }
        "click" | "doubleclick" | "rightclick" => {
            let toks = tokenize_args(rest);
            if toks.len() < 2 {
                return reject("expected `click X Y [right|double]`");
            }
            let (Some(x), Some(y)) = (parse_coord(toks[0]), parse_coord(toks[1])) else {
                return reject("invalid coordinates in `click`");
            };
            let mut button = if verb == "rightclick" {
                ClickButton::Right
            } else {
                ClickButton::Left
            };
            let mut double = verb == "doubleclick";
            for mod_tok in &toks[2..] {
                match mod_tok.to_ascii_lowercase().as_str() {
                    "right" => button = ClickButton::Right,
                    "left" => button = ClickButton::Left,
                    "double" | "x2" => double = true,
                    _ => {}
                }
            }
            LineParse::Command(Command::Click {
                x,
                y,
                button,
                double,
            })
        }
        "key" | "hotkey" => {
            let keys: Vec<String> = rest
                .split('+')
                .map(|k| k.trim().to_ascii_lowercase())
                .filter(|k| !k.is_empty())
                .collect();
            if keys.is_empty() {
                reject("expected `key KEY[+KEY]`")
            } else {
                LineParse::Command(Command::Key { keys })
            }
        }
        "scroll" => {
            let toks = tokenize_args(rest);
            if toks.is_empty() {
                return reject("expected `scroll (#N|X Y) up|down N`");
            }
            let (target, dir_idx) = if let Some(id) = parse_element_id(toks[0]) {
                (ScrollTarget::Element { id }, 1)
            } else if toks.len() >= 3 {
                let (Some(x), Some(y)) = (parse_coord(toks[0]), parse_coord(toks[1])) else {
                    return reject("invalid coordinates in `scroll`");
                };
                (ScrollTarget::Point { x, y }, 2)
            } else {
                return reject("expected `scroll (#N|X Y) up|down N`");
            };
            let Some(dir_tok) = toks.get(dir_idx) else {
                return reject("missing direction in `scroll`");
            };
            let direction = match dir_tok.to_ascii_lowercase().as_str() {
                "up" => ScrollDir::Up,
                "down" => ScrollDir::Down,
                _ => return reject("scroll direction must be `up` or `down`"),
            };
            let amount = toks
                .get(dir_idx + 1)
                .and_then(|t| t.parse::<u32>().ok())
                .unwrap_or(3)
                .clamp(1, MAX_SCROLL_AMOUNT);
            LineParse::Command(Command::Scroll {
                target,
                direction,
                amount,
            })
        }
        "open" => match parse_quoted_or_tail(rest) {
            Some(target) => match parse_open_target(&target) {
                Ok(parsed) => LineParse::Command(Command::Open { target: parsed }),
                Err(reason) => reject(&reason),
            },
            None => reject("expected `open \"App\"` or `open \"https://...\"`"),
        },
        "wait" => {
            let toks = tokenize_args(rest);
            let Some(ms) = toks.first().and_then(|t| t.parse::<u64>().ok()) else {
                return reject("expected `wait MS`");
            };
            if ms > MAX_WAIT_MS {
                return reject("wait exceeds MAX_WAIT_MS (5000)");
            }
            LineParse::Command(Command::Wait { ms })
        }
        "inspect" => {
            let toks = tokenize_args(rest);
            if toks.len() < 4 {
                return reject("expected `inspect X Y W H`");
            }
            let (Some(x), Some(y), Some(w), Some(h)) = (
                parse_coord(toks[0]),
                parse_coord(toks[1]),
                parse_coord(toks[2]),
                parse_coord(toks[3]),
            ) else {
                return reject("invalid coordinates in `inspect`");
            };
            if w <= 0 || h <= 0 {
                return reject("inspect width and height must be positive");
            }
            LineParse::Command(Command::Inspect { x, y, w, h })
        }
        "ask" => match parse_quoted_or_tail(rest) {
            Some(question) => LineParse::Command(Command::Ask { question }),
            None => reject("expected `ask \"question\"`"),
        },
        "say" => match parse_quoted_or_tail(rest) {
            Some(text) => LineParse::Command(Command::Say { text }),
            None => reject("expected `say \"text\"`"),
        },
        "done" | "finish" => match parse_quoted_or_tail(rest) {
            Some(summary) => LineParse::Command(Command::Done { summary }),
            None => LineParse::Command(Command::Done {
                summary: "completed".into(),
            }),
        },
        "fail" => match parse_quoted_or_tail(rest) {
            Some(reason) => LineParse::Command(Command::Fail { reason }),
            None => reject("expected `fail \"reason\"`"),
        },
        _ => LineParse::Prose(trimmed.to_string()),
    }
}

/// Parse a full non-streaming model reply. Drops the trailing line when `truncated`
/// is `true`, retains prose lines as narration, and caps executed commands at 6.
pub fn parse_reply(text: &str, truncated: bool) -> ParsedReply {
    let mut lines: Vec<&str> = text.lines().collect();
    let mut out = ParsedReply::default();

    if truncated {
        while let Some(last) = lines.pop() {
            if !last.trim().is_empty() {
                out.dropped_truncated = Some(last.trim().to_string());
                break;
            }
        }
    }

    for line in lines {
        match parse_line(line) {
            LineParse::Empty => {}
            LineParse::Prose(p) => out.prose.push(p),
            LineParse::Rejected { raw, reason } => out.rejected.push((raw, reason)),
            LineParse::Command(cmd) => {
                if out.commands.len() < MAX_COMMANDS_PER_REPLY {
                    out.commands.push(cmd);
                }
            }
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use sovereign_dive::{ClickButton, OpenTarget, ScrollDir, ScrollTarget, MAX_WAIT_MS};

    #[test]
    fn parses_all_v1_grammar_verbs() {
        assert_eq!(
            parse_line("press #3"),
            LineParse::Command(Command::Press { target_el: 3 })
        );
        assert_eq!(
            parse_line(r#"type #2 "hello world""#),
            LineParse::Command(Command::TypeEl {
                target_el: 2,
                text: "hello world".into(),
            })
        );
        assert_eq!(
            parse_line("focus #1"),
            LineParse::Command(Command::Focus { target_el: 1 })
        );
        assert_eq!(
            parse_line("click 120 240"),
            LineParse::Command(Command::Click {
                x: 120,
                y: 240,
                button: ClickButton::Left,
                double: false,
            })
        );
        assert_eq!(
            parse_line("click 120 240 right"),
            LineParse::Command(Command::Click {
                x: 120,
                y: 240,
                button: ClickButton::Right,
                double: false,
            })
        );
        assert_eq!(
            parse_line("click(300, 400) double"),
            LineParse::Command(Command::Click {
                x: 300,
                y: 400,
                button: ClickButton::Left,
                double: true,
            })
        );
        assert_eq!(
            parse_line(r#"type "abc\n123""#),
            LineParse::Command(Command::TypeText {
                text: "abc\n123".into(),
            })
        );
        assert_eq!(
            parse_line("key ctrl+shift+s"),
            LineParse::Command(Command::Key {
                keys: vec!["ctrl".into(), "shift".into(), "s".into()],
            })
        );
        assert_eq!(
            parse_line("scroll #4 down 3"),
            LineParse::Command(Command::Scroll {
                target: ScrollTarget::Element { id: 4 },
                direction: ScrollDir::Down,
                amount: 3,
            })
        );
        assert_eq!(
            parse_line("scroll 50 60 up 2"),
            LineParse::Command(Command::Scroll {
                target: ScrollTarget::Point { x: 50, y: 60 },
                direction: ScrollDir::Up,
                amount: 2,
            })
        );
        assert_eq!(
            parse_line(r#"open "Notepad""#),
            LineParse::Command(Command::Open {
                target: OpenTarget::App {
                    name: "Notepad".into(),
                },
            })
        );
        assert_eq!(
            parse_line(r#"open "https://example.com""#),
            LineParse::Command(Command::Open {
                target: OpenTarget::Url {
                    url: "https://example.com".into(),
                },
            })
        );
        assert_eq!(
            parse_line("wait 500"),
            LineParse::Command(Command::Wait { ms: 500 })
        );
        assert_eq!(
            parse_line("inspect 10 20 100 80"),
            LineParse::Command(Command::Inspect {
                x: 10,
                y: 20,
                w: 100,
                h: 80,
            })
        );
        assert_eq!(
            parse_line(r#"ask "Which file?""#),
            LineParse::Command(Command::Ask {
                question: "Which file?".into(),
            })
        );
        assert_eq!(
            parse_line(r#"say "Saving file""#),
            LineParse::Command(Command::Say {
                text: "Saving file".into(),
            })
        );
        assert_eq!(
            parse_line(r#"done "Saved notes.txt""#),
            LineParse::Command(Command::Done {
                summary: "Saved notes.txt".into(),
            })
        );
        assert_eq!(
            parse_line(r#"fail "App closed""#),
            LineParse::Command(Command::Fail {
                reason: "App closed".into(),
            })
        );
        assert!(matches!(
            parse_line(&format!("wait {}", MAX_WAIT_MS + 1)),
            LineParse::Rejected { .. }
        ));
        assert!(matches!(
            parse_line(r#"open "javascript:alert(1)""#),
            LineParse::Rejected { .. }
        ));
    }

    #[test]
    fn lenient_stripping_prose_ignored_and_truncated_line_dropped() {
        let reply =
            "Sure, I will do that now.\n- `press #1`\n2. type #2 \u{201c}hello\u{201d}\nclick 640 3";
        let parsed = parse_reply(reply, true);
        assert_eq!(parsed.commands.len(), 2);
        assert_eq!(parsed.prose, vec!["Sure, I will do that now."]);
        assert_eq!(parsed.dropped_truncated.as_deref(), Some("click 640 3"));
    }

    #[test]
    fn caps_commands_per_reply_at_six() {
        let text = (1..=9)
            .map(|i| format!("press #{i}"))
            .collect::<Vec<_>>()
            .join("\n");
        let parsed = parse_reply(&text, false);
        assert_eq!(parsed.commands.len(), MAX_COMMANDS_PER_REPLY);
    }
}
