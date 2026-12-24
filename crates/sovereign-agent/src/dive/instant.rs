//! Zero-LLM deterministic instant commands routed through the exact same Dive gate & audit.

use sovereign_dive::{AxElement, Command, OpenTarget, ScrollDir, ScrollTarget};
use sovereign_safety::dive_gate::{is_risky_text, is_sensitive_target};

/// Result of an unambiguous zero-LLM local element read (non-password only).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InstantRead {
    pub element_id: u32,
    pub role: String,
    pub name: String,
    pub text: String,
}

fn strip_polite_prefix_and_punct(text: &str) -> Option<&str> {
    let mut s = text.trim();
    if s.is_empty() || s.contains('\n') || s.len() > 80 {
        return None;
    }
    let lower_init = s.to_ascii_lowercase();
    if let Some(rest) = lower_init.strip_prefix("please ") {
        s = s[s.len() - rest.len()..].trim();
    }
    s = s.trim_end_matches(['.', '!', '?', ' ']);
    (!s.is_empty()).then_some(s)
}

fn has_compound_separator(lower: &str) -> bool {
    lower.contains(';')
        || lower.contains(',')
        || lower.contains('&')
        || lower
            .split_whitespace()
            .any(|w| matches!(w, "and" | "then" | "after" | "before" | "while" | "if"))
}

fn normalize_target_label(raw: &str, role_suffixes: &[&str]) -> String {
    let mut s = raw
        .trim()
        .trim_matches('"')
        .trim_matches('\'')
        .to_ascii_lowercase();
    if let Some(rest) = s.strip_prefix("the ") {
        s = rest.trim_start().to_string();
    }
    for suffix in role_suffixes {
        if let Some(rest) = s.strip_suffix(suffix) {
            let trimmed = rest.trim_end();
            if !trimmed.is_empty() {
                s = trimmed.to_string();
                break;
            }
        }
    }
    s.trim().trim_matches('"').trim_matches('\'').to_string()
}

fn is_pressable_role(role: &str) -> bool {
    matches!(
        role.to_ascii_lowercase().as_str(),
        "button"
            | "tab"
            | "link"
            | "hyperlink"
            | "menuitem"
            | "menu item"
            | "checkbox"
            | "radio"
            | "radiobutton"
            | "toggle"
            | "splitbutton"
    )
}

fn is_safe_element_for_instant(el: &AxElement) -> bool {
    el.enabled
        && !el.is_password
        && !el.in_dialog
        && !el.name.trim().is_empty()
        && !is_risky_text(&el.name)
        && !is_sensitive_target(&el.name)
}

fn unique_element_match<'a>(
    elements: &'a [AxElement],
    label_lower: &str,
    role_filter: impl Fn(&str) -> bool,
) -> Option<&'a AxElement> {
    if label_lower.is_empty() {
        return None;
    }
    let mut matched: Option<&AxElement> = None;
    for el in elements {
        if !is_safe_element_for_instant(el) || !role_filter(&el.role) {
            continue;
        }
        if el.name.trim().to_ascii_lowercase() == label_lower {
            if matched.is_some() {
                return None; // Ambiguous: let the VLM decide.
            }
            matched = Some(el);
        }
    }
    matched
}

/// Match unambiguous zero-LLM element commands (`press`, `focus`) alongside
/// app-level [`match_instant`] commands.
///
/// Safety guarantees:
/// - Only fires on single-step commands (no compound clauses).
/// - Requires a unique exact case-insensitive match among enabled, non-password,
///   non-dialog elements that clear both `is_risky_text` and `is_sensitive_target`.
/// - Ambiguous (0 or ≥ 2 matches) or risky/sensitive targets always return `None`
///   so the full VLM + policy loop handles them.
pub fn match_instant_with_elements(text: &str, elements: &[AxElement]) -> Option<Command> {
    if let Some(cmd) = match_instant(text) {
        return Some(cmd);
    }
    let s = strip_polite_prefix_and_punct(text)?;
    let lower = s.to_ascii_lowercase();
    if has_compound_separator(&lower) {
        return None;
    }

    for prefix in ["click ", "press ", "tap ", "hit ", "select "] {
        if let Some(rest) = lower.strip_prefix(prefix) {
            let label =
                normalize_target_label(rest, &[" button", " tab", " link", " menu item", " item"]);
            let el = unique_element_match(elements, &label, is_pressable_role)?;
            return Some(Command::Press { target_el: el.id });
        }
    }

    for prefix in ["focus ", "go to ", "jump to "] {
        if let Some(rest) = lower.strip_prefix(prefix) {
            let label = normalize_target_label(
                rest,
                &[
                    " box", " field", " input", " edit", " button", " tab", " panel",
                ],
            );
            let el = unique_element_match(elements, &label, |_| true)?;
            return Some(Command::Focus { target_el: el.id });
        }
    }

    None
}

/// Match unambiguous zero-LLM read intents (`"read Notes"`, `"what is in Status"`)
/// against a unique enabled, non-password, non-sensitive UIA element.
/// Password and sensitive elements always return `None`.
pub fn match_instant_read(text: &str, elements: &[AxElement]) -> Option<InstantRead> {
    let s = strip_polite_prefix_and_punct(text)?;
    let lower = s.to_ascii_lowercase();
    if has_compound_separator(&lower) {
        return None;
    }

    for prefix in ["read ", "check ", "what is in ", "what's in ", "what does "] {
        if let Some(rest) = lower.strip_prefix(prefix) {
            let label = normalize_target_label(
                rest,
                &[
                    " say", " show", " contain", " value", " field", " box", " text",
                ],
            );
            let el = unique_element_match(elements, &label, |_| true)?;
            let text_val = el
                .value_preview
                .as_deref()
                .filter(|v| !v.is_empty())
                .unwrap_or(el.name.as_str())
                .to_string();
            return Some(InstantRead {
                element_id: el.id,
                role: el.role.clone(),
                name: el.name.clone(),
                text: text_val,
            });
        }
    }

    None
}

/// Return the app name when `cmd` is `Command::Open { target: OpenTarget::App { name } }`.
pub fn is_open_app_command(cmd: &Command) -> Option<&str> {
    match cmd {
        Command::Open {
            target: OpenTarget::App { name },
        } => Some(name.as_str()),
        _ => None,
    }
}

fn contains_word(haystack: &str, word: &str) -> bool {
    let mut offset = 0usize;
    while let Some(rel) = haystack[offset..].find(word) {
        let start = offset + rel;
        let end = start + word.len();
        let left_ok = start == 0 || !haystack[..start].chars().next_back().is_some_and(|c| c.is_ascii_alphanumeric());
        let right_ok = end == haystack.len() || !haystack[end..].chars().next().is_some_and(|c| c.is_ascii_alphanumeric());
        if left_ok && right_ok {
            return true;
        }
        offset = start + word.len().max(1);
    }
    false
}

fn is_number_token(tok: &str) -> bool {
    let s = tok.trim_matches(|c: char| matches!(c, '(' | ')' | ',' | '.' | '?' | '!' | ':' | ';'));
    if s.is_empty() {
        return false;
    }
    let mut saw_digit = false;
    for (i, ch) in s.chars().enumerate() {
        if ch.is_ascii_digit() {
            saw_digit = true;
        } else if ch == '.' || (i == 0 && ch == '-') {
            continue;
        } else {
            return false;
        }
    }
    saw_digit
}

fn looks_like_arithmetic(lower: &str) -> bool {
    let tokens: Vec<&str> = lower.split_whitespace().collect();
    // Space-separated: "7 + 7", "add 7 + 7", "multiply 6 * 8", "6 x 8", "10 - 3".
    for w in tokens.windows(3) {
        let op = w[1];
        if is_number_token(w[0])
            && is_number_token(w[2])
            && matches!(
                op,
                "+" | "-" | "*" | "/" | "x" | "×" | "÷" | "plus" | "minus" | "times"
            )
        {
            return true;
        }
    }
    // "12 divided by 4"
    for w in tokens.windows(4) {
        if is_number_token(w[0]) && w[1] == "divided" && w[2] == "by" && is_number_token(w[3]) {
            return true;
        }
    }
    // Compact form without spaces: "7+7", "6*8", "12/4", "9×3", "8÷2" (avoid paths/URLs/dates).
    for raw in tokens {
        if raw.contains("://") || raw.contains('\\') || raw.matches('/').count() > 1 {
            continue;
        }
        let tok = raw.trim_matches(|c: char| matches!(c, '(' | ')' | ',' | '?' | '!' | ':' | ';'));
        for op in ['+', '*', '×', '÷', '/'] {
            if let Some((left, right)) = tok.split_once(op) {
                if !left.is_empty() && !right.is_empty() && is_number_token(left) && is_number_token(right) {
                    return true;
                }
            }
        }
    }
    false
}

/// Deterministic app-name hint for Dive auto-targeting from a task prompt.
/// Never suggests shells (`cmd` / `powershell`) per R1.
pub fn match_task_app_hint(task: &str) -> Option<&'static str> {
    let lower = task.trim().to_ascii_lowercase();
    if lower.is_empty() {
        return None;
    }
    if lower.contains("visual studio code") || contains_word(&lower, "vscode") || lower.contains("vs code") {
        return Some("code");
    }
    if lower.contains("windows terminal") || contains_word(&lower, "terminal") {
        return Some("wt");
    }
    if contains_word(&lower, "notepad") {
        return Some("notepad");
    }
    if contains_word(&lower, "paint") || contains_word(&lower, "mspaint") {
        return Some("paint");
    }
    if lower.contains("file explorer")
        || lower.contains("file manager")
        || contains_word(&lower, "explorer")
        || lower.contains("this pc")
        || lower.contains("my computer")
        || lower.contains("create a file")
        || lower.contains("new folder")
        || lower.contains("create a folder")
    {
        return Some("explorer");
    }
    if contains_word(&lower, "settings") {
        return Some("settings");
    }
    if contains_word(&lower, "calculator")
        || contains_word(&lower, "calc")
        || contains_word(&lower, "calculate")
        || looks_like_arithmetic(&lower)
    {
        return Some("calculator");
    }
    None
}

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

    #[test]
    fn matches_unique_safe_elements_and_refuses_ambiguous_risky_or_password_targets() {
        use sovereign_dive::Rect;
        let el =
            |id, role: &str, name: &str, val: Option<&str>, is_password, in_dialog| AxElement {
                id,
                role: role.into(),
                name: name.into(),
                value_preview: val.map(str::to_owned),
                is_password,
                enabled: true,
                rect: Rect::new(0, id as i32 * 20, 80, 20),
                in_dialog,
                patterns: vec![],
            };
        let els = vec![
            el(1, "button", "OK", None, false, false),
            el(2, "button", "Apply", None, false, false),
            el(3, "button", "Delete all", None, false, false),
            el(4, "edit", "Notes", Some("hello dive"), false, false),
            el(
                5,
                "edit",
                "Password",
                Some("FIXTURE_SECRET_9999"),
                true,
                false,
            ),
            el(6, "button", "Dup", None, false, false),
            el(7, "button", "Dup", None, false, false),
            el(8, "button", "Cancel", None, false, true),
        ];

        assert_eq!(
            match_instant_with_elements("Click the OK button.", &els),
            Some(Command::Press { target_el: 1 })
        );
        assert_eq!(
            match_instant_with_elements("please press Apply", &els),
            Some(Command::Press { target_el: 2 })
        );
        assert_eq!(
            match_instant_with_elements("focus Notes", &els),
            Some(Command::Focus { target_el: 4 })
        );
        // Risky, password, duplicate, dialog, and multi-step must NOT fast-path.
        assert_eq!(match_instant_with_elements("Click Delete all", &els), None);
        assert_eq!(match_instant_with_elements("focus Password", &els), None);
        assert_eq!(match_instant_with_elements("click Dup", &els), None);
        assert_eq!(match_instant_with_elements("click Cancel", &els), None);
        assert_eq!(
            match_instant_with_elements("Read the window carefully and click Cancel.", &els),
            None
        );

        // Read fast-path works on unique non-password fields and blocks password fields.
        assert_eq!(
            match_instant_read("what is in Notes?", &els),
            Some(InstantRead {
                element_id: 4,
                role: "edit".into(),
                name: "Notes".into(),
                text: "hello dive".into(),
            })
        );
        assert_eq!(match_instant_read("read Password", &els), None);
    }

    #[test]
    fn match_task_app_hint_and_is_open_app_command() {
        assert_eq!(match_task_app_hint("open calculator"), Some("calculator"));
        assert_eq!(match_task_app_hint("calc 12 + 3"), Some("calculator"));
        assert_eq!(match_task_app_hint("7 + 7"), Some("calculator"));
        assert_eq!(match_task_app_hint("add 7 + 7"), Some("calculator"));
        assert_eq!(match_task_app_hint("multiply 6 * 8"), Some("calculator"));
        assert_eq!(match_task_app_hint("calculate 12 divided by 4"), Some("calculator"));
        assert_eq!(match_task_app_hint("12/4"), Some("calculator"));
        assert_eq!(match_task_app_hint("open file manager"), Some("explorer"));
        assert_eq!(match_task_app_hint("open file explorer"), Some("explorer"));
        assert_eq!(match_task_app_hint("show this pc"), Some("explorer"));
        assert_eq!(match_task_app_hint("open my computer"), Some("explorer"));
        assert_eq!(match_task_app_hint("create a file called notes.txt"), Some("explorer"));
        assert_eq!(match_task_app_hint("create a folder named reports"), Some("explorer"));
        assert_eq!(match_task_app_hint("make a new folder"), Some("explorer"));
        assert_eq!(match_task_app_hint("open vs code"), Some("code"));
        assert_eq!(match_task_app_hint("switch to vscode"), Some("code"));
        assert_eq!(match_task_app_hint("launch Visual Studio Code"), Some("code"));
        assert_eq!(match_task_app_hint("type hi in notepad"), Some("notepad"));
        assert_eq!(match_task_app_hint("open paint"), Some("paint"));
        assert_eq!(match_task_app_hint("open display settings"), Some("settings"));
        assert_eq!(match_task_app_hint("open windows terminal"), Some("wt"));
        assert_eq!(match_task_app_hint("open terminal"), Some("wt"));
        // R1: never hint cmd or powershell; avoid date/path false positives.
        assert_eq!(match_task_app_hint("open cmd"), None);
        assert_eq!(match_task_app_hint("open powershell"), None);
        assert_eq!(match_task_app_hint("check 2026-12-25"), None);
        assert_eq!(match_task_app_hint("open https://example.com/a/b"), None);

        assert_eq!(
            is_open_app_command(&Command::Open {
                target: OpenTarget::App {
                    name: "Calculator".into(),
                },
            }),
            Some("Calculator")
        );
        assert_eq!(
            is_open_app_command(&Command::Open {
                target: OpenTarget::Url {
                    url: "https://example.com".into(),
                },
            }),
            None
        );
        assert_eq!(is_open_app_command(&Command::Press { target_el: 1 }), None);
    }
}
