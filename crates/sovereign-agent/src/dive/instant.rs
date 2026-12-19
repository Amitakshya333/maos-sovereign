//! Zero-LLM deterministic instant commands routed through the exact same Dive gate & audit.

use sovereign_dive::{Command, OpenTarget, ScrollDir, ScrollTarget};

/// Match simple unambiguous commands that need no VLM call.
/// Returns `None` for multi-step or task-like phrases so the planner handles them.
pub fn match_instant(text: &str) -> Option<Command> {
    let mut s = text.trim();
    if s.is_empty() || s.contains('\n') || s.len() > 80 {
        return None;
    }
    // Strip common polite prefixes and trailing punctuation.
    let lower_init = s.to_ascii_lowercase();
    if let Some(rest) = lower_init.strip_prefix("please ") {
        s = s[s.len() - rest.len()..].trim();
    }
    s = s.trim_end_matches(['.', '!', ' ']);
    let lower = s.to_ascii_lowercase();

    match lower.as_str() {
        "next tab" | "switch to next tab" => {
            return Some(Command::Key {
                keys: vec!["ctrl".into(), "tab".into()],
            });
        }
        "previous tab" | "prev tab" | "switch to previous tab" => {
            return Some(Command::Key {
                keys: vec!["ctrl".into(), "shift".into(), "tab".into()],
            });
        }
        "go back" | "back" => {
            return Some(Command::Key {
                keys: vec!["alt".into(), "left".into()],
            });
        }
        _ => {}
    }

    if let Some(rest) = lower.strip_prefix("scroll ") {
        let parts: Vec<&str> = rest.split_whitespace().collect();
        if let Some(dir_str) = parts.first() {
            let direction = match *dir_str {
                "up" => Some(ScrollDir::Up),
                "down" => Some(ScrollDir::Down),
                _ => None,
            }?;
            let amount = match parts.get(1) {
                None => 3,
                Some(tok) if parts.len() == 2 => tok.parse::<u32>().ok()?.clamp(1, 30),
                _ => return None,
            };
            return Some(Command::Scroll {
                target: ScrollTarget::Point { x: 0, y: 0 },
                direction,
                amount,
            });
        }
    }

    if let Some(rest) = lower.strip_prefix("open ") {
        let raw_name = s[s.len() - rest.len()..].trim().trim_matches('"');
        if raw_name.is_empty() {
            return None;
        }
        // Reject compound/task-like phrases (`open Notepad and write ...`).
        let name_lower = raw_name.to_ascii_lowercase();
        let has_task_word = name_lower.split_whitespace().any(|w| {
            matches!(
                w,
                "and" | "then" | "to" | "with" | "for" | "from" | "in" | "into" | "that" | "if"
            )
        });
        if has_task_word || raw_name.split_whitespace().count() > 3 {
            return None;
        }
        if name_lower.starts_with("http://") || name_lower.starts_with("https://") {
            return Some(Command::Open {
                target: OpenTarget::Url {
                    url: raw_name.to_string(),
                },
            });
        }
        if raw_name.contains(':') {
            return None;
        }
        return Some(Command::Open {
            target: OpenTarget::App {
                name: raw_name.to_string(),
            },
        });
    }

    None
}

#[cfg(test)]
mod tests {
    use super::*;
    use sovereign_dive::{OpenTarget, ScrollDir};

    #[test]
    fn matches_supported_instant_commands_and_passes_complex_tasks_to_vlm() {
        assert!(matches!(
            match_instant("scroll down"),
            Some(Command::Scroll {
                direction: ScrollDir::Down,
                ..
            })
        ));
        assert!(matches!(
            match_instant("scroll up 5"),
            Some(Command::Scroll {
                direction: ScrollDir::Up,
                amount: 5,
                ..
            })
        ));
        assert_eq!(
            match_instant("next tab"),
            Some(Command::Key {
                keys: vec!["ctrl".into(), "tab".into()],
            })
        );
        assert_eq!(
            match_instant("previous tab"),
            Some(Command::Key {
                keys: vec!["ctrl".into(), "shift".into(), "tab".into()],
            })
        );
        assert_eq!(
            match_instant("go back"),
            Some(Command::Key {
                keys: vec!["alt".into(), "left".into()],
            })
        );
        assert_eq!(
            match_instant("open Notepad"),
            Some(Command::Open {
                target: OpenTarget::App {
                    name: "Notepad".into(),
                },
            })
        );
        assert_eq!(match_instant("open Notepad and write hello world"), None);
    }
}
