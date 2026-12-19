// Copyright (c) 2026 The OpenSkyDrive contributors
// Licensed under the MIT License OR Apache-2.0 (see LICENSE-MIT/LICENSE-APACHE in upstream repository).
// ported from OpenSkyDrive/openskydrive@89050aa5878e8e5ff7879b233f4b4928f24fa69e:crates/osd-command/src/parse.rs
// Leniency adapted from walidboulanouar/freefall@67d375713405aab12cea4bc5eadab121d822af71:src/freefall/commands.py (MIT).

//! Tolerant line-command parser for MAOS Dive v1 grammar (`CONTRACTS.md` §2).

use sovereign_dive::Command;

pub const MAX_COMMANDS_PER_REPLY: usize = 6;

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

pub fn parse_line(_line: &str) -> LineParse {
    LineParse::Empty
}

pub fn parse_reply(_text: &str, _truncated: bool) -> ParsedReply {
    ParsedReply::default()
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
        let reply = "Sure, I will do that now.\n- `press #1`\n2. type #2 \u{201c}hello\u{201d}\nclick 640 3";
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
