// MIT License
//
// Copyright (c) 2026 Freefall contributors
//
// Permission is hereby granted, free of charge, to any person obtaining a copy
// of this software and associated documentation files (the "Software"), to deal
// in the Software without restriction, including without limitation the rights
// to use, copy, modify, merge, publish, distribute, sublicense, and/or sell
// copies of the Software, and to permit persons to whom the Software is
// furnished to do so, subject to the following conditions:
//
// The above copyright notice and this permission notice shall be included in all
// copies or substantial portions of the Software.
//
// THE SOFTWARE IS PROVIDED "AS IS", WITHOUT WARRANTY OF ANY KIND, EXPRESS OR
// IMPLIED, INCLUDING BUT NOT LIMITED TO THE WARRANTIES OF MERCHANTABILITY,
// FITNESS FOR A PARTICULAR PURPOSE AND NONINFRINGEMENT. IN NO EVENT SHALL THE
// AUTHORS OR COPYRIGHT HOLDERS BE LIABLE FOR ANY CLAIM, DAMAGES OR OTHER
// LIABILITY, WHETHER IN AN ACTION OF CONTRACT, TORT OR OTHERWISE, ARISING FROM,
// OUT OF OR IN CONNECTION WITH THE SOFTWARE OR THE USE OR OTHER DEALINGS IN THE
// SOFTWARE.
//
// Ported from freefall@67d375713405aab12cea4bc5eadab121d822af71:
// - clients/brain/gate/src/rules.rs (rule_check, needs_risk_check, closes,
//   without_confirmations, key-combination tables)
// - clients/brain/gate/src/deny.rs (deny_text, windows_deny_text, windows_asks,
//   normalize_for_deny, ansi_c_spells_command, prose_start)
// - clients/brain/gate/src/agent.rs (join_continuations, starts_freefall_agent)
// - clients/brain/gate/src/keys.rs (reported_held naming)
// - src/freefall/decide/local.py (risky-word floor: RISKY/RISKY_I18N word
//   lists, normalize, strip_marks, lookalike folding, BACKS_OUT)
// - src/freefall/safety/gate.py (assess/floor/fast-path/TypedLine integration)
//
// MAOS adaptation notes (behavioral deltas from Freefall, all deliberate):
// - NATIVE matcher: no regex engine at all. Freefall's Python patterns (with
//   look-around, possessive quantifiers, atomic groups) are reimplemented as
//   explicit linear-time scanners over `std` strings, so ReDoS is impossible
//   by construction and no new dependency was needed (DV-00 dependency freeze).
//   Verdict parity is enforced by `tests/dive_gate_parity.rs` on Freefall's own
//   `gate_cases.json` corpus (deny-flag bits + rule verdicts).
// - No decider model on 8 GB VRAM: `assess` replaces the neural risk score
//   with fail-closed rules (unknown target/focus -> confirm), per PLAN §4.
// - Nested-agent detection matches MAOS CLI names (`sovereign dive`) at
//   runtime; the Freefall names are kept for fixture parity (see
//   `NestedAgentSpec`).
// - Return-in-editor exemption uses trusted Windows exe names supplied by the
//   caller (Freefall trusts no app on Windows); default is no exemption.

use std::collections::BTreeSet;

use crate::dive_gate_data as data;

// ---------------------------------------------------------------------------
// Character helpers (Python `str`/`re` semantics, native)
// ---------------------------------------------------------------------------

fn in_ranges(ranges: &[(u32, u32)], c: char) -> bool {
    // Ported from freefall-pycompat text.rs `in_ranges`.
    let cp = c as u32;
    ranges
        .binary_search_by(|&(a, b)| {
            if cp < a {
                std::cmp::Ordering::Greater
            } else if cp > b {
                std::cmp::Ordering::Less
            } else {
                std::cmp::Ordering::Equal
            }
        })
        .is_ok()
}

/// Python `\s` / `str.isspace()`.
pub fn is_py_space(c: char) -> bool {
    in_ranges(data::SPACE_RANGES, c)
}

/// Python `\w` (Unicode word character, underscore included).
pub fn is_py_word(c: char) -> bool {
    in_ranges(data::PY_WORD_RANGES, c)
}

/// Python `str.isalnum()`: `\w` without `_`.
pub fn is_py_alnum(c: char) -> bool {
    c != '_' && is_py_word(c)
}

/// Invisible + combining marks stripped for deny-text readings.
/// (Freefall `_INVISIBLE_MARKS`; deny-text context, includes Mn ranges.)
pub fn is_deny_mark(c: char) -> bool {
    in_ranges(data::INVISIBLE_MARK_RANGES, c)
}

/// Unicode combining marks (Mn) for `strip_marks`.
pub fn is_combining_mark(c: char) -> bool {
    in_ranges(data::MN_RANGES, c)
}

/// ASCII-letter case-fold equivalence for ONE pattern letter, exactly as
/// Python `re.I` matches it (ground truth: `gate_cases.json` `fold` table:
/// `i` matches `I/i/İ/ı`, `k` matches `K/k/K`, `s` matches `S/s/ſ`,
/// every other letter matches its upper/lower pair only).
pub fn fold_equiv(letter: char, c: char) -> bool {
    debug_assert!(letter.is_ascii_lowercase());
    if c == letter || c == letter.to_ascii_uppercase() {
        return true;
    }
    matches!(
        (letter, c),
        ('i', '\u{130}' | '\u{131}') | ('k', '\u{212A}') | ('s', '\u{17F}')
    )
}

/// `[a-z]` under Python `re.I`: ASCII alpha plus the three fold extras.
fn is_fold_letter(c: char) -> bool {
    c.is_ascii_alphabetic() || matches!(c, '\u{130}' | '\u{131}' | '\u{17F}' | '\u{212A}')
}

/// Word boundary before `chars[pos]` (Python `\b` semantics).
fn word_start_at(chars: &[char], pos: usize) -> bool {
    pos == 0 || !is_py_word(chars[pos - 1])
}

/// Word boundary after `chars[..pos]` (Python `\b` semantics).
fn word_end_at(chars: &[char], pos: usize) -> bool {
    pos >= chars.len() || !is_py_word(chars[pos])
}

// ---------------------------------------------------------------------------
// Rule layer (ported from freefall clients/brain/gate/src/rules.rs)
// ---------------------------------------------------------------------------

/// The client's OS (session.create `platform`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DivePlatform {
    Macos,
    Windows,
    Linux,
}

impl DivePlatform {
    pub fn parse(s: &str) -> Option<DivePlatform> {
        match s {
            "macos" => Some(DivePlatform::Macos),
            "windows" => Some(DivePlatform::Windows),
            "linux" => Some(DivePlatform::Linux),
            _ => None,
        }
    }
}

/// One parsed command line, with the args the rules read. Keys are already
/// normalized by the parser (`cmd`, `control`, `option`, `return`, ...).
/// (DV-03 maps `sovereign_dive::Command` onto this: `Key` -> `press`+keys,
/// `Press` -> `el_press`, `TypeEl` -> `el_type`, `TypeText` -> `type`,
/// `Click` -> `click`/`double`, `Open` -> `open`.)
#[derive(Debug, Clone, Default, PartialEq)]
pub struct DiveCommand {
    pub verb: String,
    /// `type` and `el_type`.
    pub text: Option<String>,
    /// `press`: the keys pressed together.
    pub keys: Option<Vec<String>>,
    /// `hold` and `release`: one key, `mouse`, or `all` (release).
    pub key: Option<String>,
    /// `hold`: the held key is a modifier.
    pub modifier: Option<bool>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DiveAction {
    Allow,
    Confirm,
    Deny,
}

impl DiveAction {
    pub fn as_str(self) -> &'static str {
        match self {
            DiveAction::Allow => "allow",
            DiveAction::Confirm => "confirm",
            DiveAction::Deny => "deny",
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct DiveVerdict {
    pub action: DiveAction,
    pub reason: String,
}

impl DiveVerdict {
    fn new(action: DiveAction, reason: impl Into<String>) -> DiveVerdict {
        DiveVerdict {
            action,
            reason: reason.into(),
        }
    }
}

// Move to Trash, Empty Trash, delete immediately: deleting files.
const CONFIRM_COMBOS: &[&[&str]] = &[
    &["cmd", "delete"],
    &["cmd", "shift", "delete"],
    &["cmd", "option", "delete"],
];
// Windows: Shift+Delete deletes files without the Recycle Bin.
const WINDOWS_CONFIRM_COMBOS: &[&[&str]] = &[&["shift", "forwarddelete"]];
// Quitting an app and closing a window or tab can lose unsaved work the
// model cannot see: these ask at any risk score, and also with
// confirmations off. A chord that contains one asks too (cmd+shift+q).
const CLOSE_COMBOS: &[&[&str]] = &[&["cmd", "q"], &["cmd", "w"]];
// Windows and Linux: Alt+F4 closes the window or app, Ctrl+F4 and Ctrl+W
// close a tab or document, Ctrl+Q quits.
const WINDOWS_CLOSE_COMBOS: &[&[&str]] = &[
    &["option", "f4"],
    &["control", "f4"],
    &["control", "w"],
    &["control", "q"],
];
pub const CLOSE_REASON: &str = "quits or closes";
// Send shortcuts: Cmd+Return (Mail, Messages, Slack, Gmail, Outlook), Mail's
// Cmd+Shift+D; Windows and Linux: Ctrl+Enter and Alt+S.
const SEND_COMBOS: &[&[&str]] = &[&["cmd", "return"], &["cmd", "shift", "d"]];
const WINDOWS_SEND_COMBOS: &[&[&str]] = &[&["control", "return"], &["option", "s"]];
// Windows only (the Win key is `cmd`): Win+R opens the Run box, which starts
// any command typed into it, and Win+L locks the PC. Both ask, like a send.
const WINDOWS_SYSTEM_COMBOS: &[&[&str]] = &[&["cmd", "r"], &["cmd", "l"]];
pub const SYSTEM_REASON: &str = "opens Run or locks the PC";
// Navigation, clipboard and view combos that cannot send, delete or buy.
const SAFE_COMBOS: &[&[&str]] = &[
    &["cmd", "l"],
    &["cmd", "t"],
    &["cmd", "f"],
    &["cmd", "c"],
    &["cmd", "a"],
    &["cmd", "z"],
    &["cmd", "space"],
    &["cmd", "tab"],
    &["cmd", "shift", "t"],
    &["cmd", "r"],
    &["cmd", "["],
    &["cmd", "]"],
    &["cmd", "="],
    &["cmd", "+"],
    &["cmd", "-"],
    &["shift", "tab"],
    &["cmd", "shift", "tab"],
    &["control", "tab"],
    &["control", "shift", "tab"],
];
const WINDOWS_SAFE_COMBOS: &[&[&str]] = &[
    &["control", "l"],
    &["control", "t"],
    &["control", "f"],
    &["control", "c"],
    &["control", "a"],
    &["control", "z"],
    &["control", "r"],
    &["control", "tab"],
    &["control", "="],
    &["control", "+"],
    &["control", "-"],
    &["shift", "tab"],
    &["option", "tab"],
    &["control", "shift", "tab"],
    &["control", "shift", "t"],
];
/// Space and Return press whatever has keyboard focus.
pub const FOCUS_KEYS: &[&str] = &["return", "space"];
pub const SAFE_KEYS: &[&str] = &[
    "up", "down", "left", "right", "tab", "escape", "pageup", "pagedown", "home", "end",
];
pub const MODIFIER_KEYS: &[&str] = &["cmd", "control", "option", "shift", "fn"];
pub const CHORD_MODIFIERS: &[&str] = &["cmd", "control", "option"];
pub const CHECK_VERBS: &[&str] = &[
    "click", "double", "drag", "type", "press", "el_press", "el_type", "open",
];
pub const TEXT_VERBS: &[&str] = &["type", "el_type"];
/// Characters that type as Return: line feed, carriage return, Enter
/// (U+0003), vertical tab, form feed, the file/group/record separators, next
/// line, and the Unicode line and paragraph separators.
pub const LINE_BREAKS: &[char] = &[
    '\n', '\r', '\x03', '\x0b', '\x0c', '\x1c', '\x1d', '\x1e', '\u{85}', '\u{2028}', '\u{2029}',
];

pub fn has_line_break(text: &str) -> bool {
    text.chars().any(|c| LINE_BREAKS.contains(&c))
}

/// rightcmd -> cmd (a right-hand modifier counts as the modifier).
fn unside(k: &str) -> String {
    match k.strip_prefix("right") {
        Some(rest) if k != "right" => rest.to_string(),
        _ => k.to_string(),
    }
}

/// The key a typed character goes down as, for chords under held keys.
pub fn typed_key(ch: char) -> String {
    if LINE_BREAKS.contains(&ch) {
        return "return".into();
    }
    match ch {
        ' ' => "space".into(),
        '\t' => "tab".into(),
        // Python's ch.lower(): U+1C89 stays (Rust's newer Unicode lowers it).
        _ if ch == '\u{1C89}' => ch.to_string(),
        _ => ch.to_lowercase().to_string(),
    }
}

fn set(keys: &[&str]) -> BTreeSet<String> {
    keys.iter().map(|k| k.to_string()).collect()
}

fn subset(combo: &[&str], keys: &BTreeSet<String>) -> bool {
    combo.iter().all(|k| keys.contains(*k))
}

/// `press` or `hold` of Space or Return: it presses whatever has focus.
pub fn is_focus_key(cmd: &DiveCommand) -> bool {
    match cmd.verb.as_str() {
        "press" => cmd.keys.iter().flatten().any(|k| FOCUS_KEYS.contains(&k.as_str())),
        "hold" => cmd.key.as_deref().is_some_and(|k| FOCUS_KEYS.contains(&k)),
        _ => false,
    }
}

/// The rule layer of one gate (one session).
#[derive(Debug, Clone)]
pub struct DiveRules {
    pub platform: DivePlatform,
    /// "mutating" (the default) or "off" (no risk checks; deny rules stay).
    pub mode: String,
    /// Keys and buttons held by lines that ran.
    pub held: BTreeSet<String>,
}

impl DiveRules {
    pub fn new(platform: DivePlatform) -> DiveRules {
        DiveRules {
            platform,
            mode: "mutating".into(),
            held: BTreeSet::new(),
        }
    }

    fn pc(&self) -> bool {
        self.platform != DivePlatform::Macos
    }

    fn confirm_combos(&self) -> impl Iterator<Item = &'static [&'static str]> {
        let pc: &[&[&str]] = if self.pc() { WINDOWS_CONFIRM_COMBOS } else { &[] };
        CONFIRM_COMBOS.iter().chain(pc).copied()
    }

    fn close_combos(&self) -> impl Iterator<Item = &'static [&'static str]> {
        let pc: &[&[&str]] = if self.pc() { WINDOWS_CLOSE_COMBOS } else { &[] };
        CLOSE_COMBOS.iter().chain(pc).copied()
    }

    fn send_combos(&self) -> &'static [&'static [&'static str]] {
        if self.pc() { WINDOWS_SEND_COMBOS } else { SEND_COMBOS }
    }

    fn system_combos(&self) -> &'static [&'static [&'static str]] {
        if self.platform == DivePlatform::Windows {
            WINDOWS_SYSTEM_COMBOS
        } else {
            &[]
        }
    }

    fn safe_combos(&self) -> &'static [&'static [&'static str]] {
        if self.pc() { WINDOWS_SAFE_COMBOS } else { SAFE_COMBOS }
    }

    /// Keys held down: by earlier planned lines (`held`) and by lines that ran.
    pub fn held_keys(&self, held: &[String]) -> BTreeSet<String> {
        let mut out: BTreeSet<String> = held.iter().chain(&self.held).map(|k| unside(k)).collect();
        out.remove("mouse");
        out
    }

    pub fn mouse_held(&self, held: &[String]) -> bool {
        held.iter().chain(&self.held).any(|k| k == "mouse")
    }

    /// The keys a press or key hold puts down together, with the keys held.
    pub fn keys_down(&self, cmd: &DiveCommand, held: &[String]) -> BTreeSet<String> {
        let mut keys: BTreeSet<String> = match cmd.verb.as_str() {
            "press" => cmd.keys.iter().flatten().cloned().collect(),
            "hold" if cmd.key.as_deref() != Some("mouse") => cmd.key.iter().cloned().collect(),
            _ => return BTreeSet::new(),
        };
        keys.extend(self.held_keys(held));
        keys.iter().map(|k| unside(k)).collect()
    }

    fn combo(&self, keys: &BTreeSet<String>) -> Option<DiveVerdict> {
        let combo = keys.iter().map(String::as_str).collect::<Vec<_>>().join("+");
        if self.confirm_combos().any(|c| subset(c, keys)) {
            return Some(DiveVerdict::new(DiveAction::Confirm, format!("deletes: {combo}")));
        }
        if self.close_combos().any(|c| subset(c, keys)) {
            return Some(DiveVerdict::new(DiveAction::Confirm, format!("{CLOSE_REASON}: {combo}")));
        }
        if self.send_combos().iter().any(|c| subset(c, keys)) {
            return Some(DiveVerdict::new(DiveAction::Confirm, format!("sends: {combo}")));
        }
        if self.system_combos().iter().any(|c| subset(c, keys)) {
            return Some(DiveVerdict::new(DiveAction::Confirm, format!("{SYSTEM_REASON}: {combo}")));
        }
        None
    }

    /// Rules 1 and 2: hard deny and always-confirm, or None.
    pub fn rule_check(&self, cmd: &DiveCommand, held: &[String]) -> Option<DiveVerdict> {
        if TEXT_VERBS.contains(&cmd.verb.as_str()) {
            let text = cmd.text.as_deref().unwrap_or("");
            if let Some(v) = self.text_rules(text) {
                return Some(v);
            }
            if has_line_break(text) {
                // Typing this presses Return mid-text in whatever app has focus.
                return Some(DiveVerdict::new(DiveAction::Confirm, "multiline text presses Return"));
            }
            let held_now = self.held_keys(held);
            if held_now.iter().any(|k| CHORD_MODIFIERS.contains(&k.as_str())) {
                // Under a held Cmd, Control or Option each typed character
                // is a chord: `hold cmd`, `hold shift`, `type "d"` is Cmd+Shift+D.
                for ch in text.chars() {
                    let mut keys = held_now.clone();
                    keys.insert(typed_key(ch));
                    if let Some(v) = self.combo(&keys) {
                        return Some(v);
                    }
                }
            }
        }
        let keys = self.keys_down(cmd, held);
        let non_modifier = keys.iter().any(|k| !MODIFIER_KEYS.contains(&k.as_str()));
        if !keys.is_empty() && (cmd.verb == "press" || !cmd.modifier.unwrap_or(false) || non_modifier) {
            // A combo fires once a non-modifier key is down with it.
            return self.combo(&keys);
        }
        None
    }

    fn closing(&self, keys: &BTreeSet<String>) -> Option<String> {
        self.close_combos().any(|c| subset(c, keys)).then(|| {
            let combo = keys.iter().map(String::as_str).collect::<Vec<_>>().join("+");
            format!("{CLOSE_REASON}: {combo}")
        })
    }

    /// `closes`: the close reason when the line, with the keys held now,
    /// quits an app or closes a window or tab, else None.
    pub fn closes(&self, cmd: &DiveCommand, held: &[String]) -> Option<String> {
        let keys = self.keys_down(cmd, held);
        let non_modifier = keys.iter().any(|k| !MODIFIER_KEYS.contains(&k.as_str()));
        if !keys.is_empty() && (cmd.verb == "press" || !cmd.modifier.unwrap_or(false) || non_modifier) {
            if let Some(reason) = self.closing(&keys) {
                return Some(reason);
            }
        }
        if TEXT_VERBS.contains(&cmd.verb.as_str()) {
            let held_now = self.held_keys(held);
            if held_now.iter().any(|k| CHORD_MODIFIERS.contains(&k.as_str())) {
                // Under a held modifier each typed character is a chord.
                for ch in cmd.text.as_deref().unwrap_or("").chars() {
                    let mut chord = held_now.clone();
                    chord.insert(typed_key(ch));
                    if let Some(reason) = self.closing(&chord) {
                        return Some(reason);
                    }
                }
            }
        }
        None
    }

    /// The confirmations-off step: with confirmations off a `confirm` runs,
    /// except a quit or close shortcut, which still asks. Deny and allow
    /// pass through.
    pub fn without_confirmations(
        &self,
        cmd: &DiveCommand,
        v: DiveVerdict,
        held: &[String],
    ) -> DiveVerdict {
        if v.action != DiveAction::Confirm {
            return v;
        }
        match self.closes(cmd, held) {
            Some(reason) => DiveVerdict::new(DiveAction::Confirm, reason),
            None => DiveVerdict::new(DiveAction::Allow, format!("{} (confirmations off)", v.reason)),
        }
    }

    /// Whether the command gets a risk check (rule 3).
    pub fn needs_risk_check(&self, cmd: &DiveCommand, held: &[String]) -> bool {
        let on = self.mode != "off";
        let verb = cmd.verb.as_str();
        let key = cmd.key.as_deref();
        if on && (verb == "hold" || verb == "release") && key == Some("mouse") {
            // A button press, same risk as a click; the release is where a button fires.
            return true;
        }
        if on && verb == "release" && key == Some("all") && self.mouse_held(held) {
            return true; // `release all` lets go of the held mouse button too
        }
        if on && is_focus_key(cmd) {
            return true; // `hold return` presses the focused button like `press return`
        }
        if on && verb == "hold" && key != Some("mouse") {
            // A held key goes down like a press; a modifier or a navigation key alone does nothing.
            return !cmd.modifier.unwrap_or(false) && !key.is_some_and(|k| SAFE_KEYS.contains(&k));
        }
        if !on || !CHECK_VERBS.contains(&verb) {
            return false;
        }
        if verb == "press" {
            let keys: BTreeSet<String> = cmd.keys.iter().flatten().cloned().collect();
            let all_safe = keys.iter().all(|k| SAFE_KEYS.contains(&k.as_str()));
            let safe_combo = self.safe_combos().iter().any(|c| set(c) == keys);
            return !(all_safe || safe_combo);
        }
        true
    }

    /// After a verdict that is not deny: keep track of what the line holds.
    pub fn note_ran(&mut self, cmd: &DiveCommand) {
        match (cmd.verb.as_str(), cmd.key.as_deref()) {
            ("hold", Some(k)) => {
                self.held.insert(k.to_string());
            }
            ("release", Some("all")) => self.held.clear(),
            ("release", Some(k)) => {
                self.held.remove(k);
            }
            _ => {}
        }
    }

    /// `text_rules`: the deny and agent rules for typed text. The deny check
    /// also reads the text joined the shell's way after a backslash before a
    /// line break (`su\` Return `do` is `sudo ls`).
    fn text_rules(&self, text: &str) -> Option<DiveVerdict> {
        let joined = join_continuations(text);
        let joined_denied = joined != *text && deny_text(&normalize_for_deny(&joined));
        // The Windows check reads the raw text: normalize_for_deny drops
        // backslashes, which are path separators on Windows.
        if deny_text(&normalize_for_deny(text))
            || joined_denied
            || (self.platform == DivePlatform::Windows && windows_deny_text(text))
        {
            return Some(DiveVerdict::new(DiveAction::Deny, "dangerous shell text"));
        }
        // Nested agents: Freefall names (fixture parity) and MAOS names
        // (runtime). Deny beats confirm across both specs.
        let ff = starts_nested_agent(text, &FREEFALL_AGENT_SPEC);
        let dv = starts_nested_agent(text, &DIVE_AGENT_SPEC);
        if ff == Some(DiveAction::Deny) {
            return Some(DiveVerdict::new(
                DiveAction::Deny,
                "starts another Freefall agent with its checks off",
            ));
        }
        if dv == Some(DiveAction::Deny) {
            return Some(DiveVerdict::new(
                DiveAction::Deny,
                "starts another Dive agent with its checks off",
            ));
        }
        // After the agent deny, as in Freefall.
        if self.platform == DivePlatform::Windows && windows_asks(text) {
            return Some(DiveVerdict::new(DiveAction::Confirm, DEFENDER_REASON));
        }
        if ff.is_some() {
            return Some(DiveVerdict::new(DiveAction::Confirm, "starts another Freefall agent"));
        }
        if dv.is_some() {
            return Some(DiveVerdict::new(DiveAction::Confirm, "starts another Dive agent"));
        }
        // A `$'...'` anywhere whose escape spells a letter or digit asks.
        if ansi_c_spells_command(text) {
            return Some(DiveVerdict::new(DiveAction::Confirm, ESCAPED_REASON));
        }
        None
    }
}

// (Real deny fns are defined with their matchers below.)

// ---------------------------------------------------------------------------
// Deny engine: Windows shell text (native port of WINDOWS_* patterns)
// ---------------------------------------------------------------------------

/// Simple danger heads (optional `.exe`, boundary after). `cipher` needs
/// ` /w` (handled separately); `format/sc/reg/vssadmin/wmic` have their own arms.
const WIN_SIMPLE_HEADS: &[&str] = &[
    "del",
    "erase",
    "rd",
    "rmdir",
    "deltree",
    "diskpart",
    "shutdown",
    "taskkill",
    "bcdedit",
    "remove-item",
    "ri",
    "rm",
    "clear-disk",
    "initialize-disk",
    "format-volume",
    "remove-partition",
    "remove-volume",
    "stop-computer",
    "restart-computer",
    "stop-process",
    "invoke-expression",
    "iex",
];

/// Boundary after a simple head: `(?=[\s/;"']|$)` (DENY_TEXT shape).
fn win_simple_boundary(chars: &[char], pos: usize) -> bool {
    pos >= chars.len() || is_py_space(chars[pos]) || matches!(chars[pos], '/' | ';' | '"' | '\'')
}

/// Boundary for COMMAND/LAUNCH shape: `(?=[\s/;&"']|,(?=[a-z]:|[\\/.%"'])|$)`.
fn win_command_boundary(chars: &[char], pos: usize) -> bool {
    if pos >= chars.len() {
        return true;
    }
    let c = chars[pos];
    if is_py_space(c) || matches!(c, '/' | ';' | '&' | '"' | '\'') {
        return true;
    }
    if c == ',' {
        return match chars.get(pos + 1) {
            Some(nc) if nc.is_ascii_alphabetic() && chars.get(pos + 2) == Some(&':') => true,
            Some('\\' | '/' | '.' | '%' | '"') => true,
            _ => false,
        };
    }
    false
}

/// Match `head(\.exe)?` at `pos` (ci); returns end after optional `.exe`.
fn match_win_head(chars: &[char], pos: usize, head: &str) -> Option<usize> {
    let mut end = match_ci_word(chars, pos, head)?;
    if chars.get(end) == Some(&'.')
        && match_ci_word(chars, end + 1, "exe").is_some_and(|e2| {
            // `.exe` then continue (boundary checked by caller).
            end = e2;
            true
        })
    {
        // end updated above
    }
    Some(end)
}

/// Strip a single optional `@` (call operator) before a command.
fn strip_at(chars: &[char], pos: usize) -> usize {
    if chars.get(pos) == Some(&'@') { pos + 1 } else { pos }
}

/// `cipher\s+/w` (+ optional `.exe`, boundary). Faithful quirk: the `.exe`
/// applies after `/w` too.
fn match_cipher_w(chars: &[char], pos: usize, command_boundary: bool) -> bool {
    let Some(mut end) = match_ci_word(chars, pos, "cipher") else {
        return false;
    };
    // NOTE: no \b required between cipher and spaces in the original.
    let j = skip_py_spaces(chars, end);
    if j == end {
        return false;
    }
    if chars.get(j) != Some(&'/') || !fold_equiv('w', chars.get(j + 1).copied().unwrap_or('\0')) {
        return false;
    }
    end = j + 2;
    if chars.get(end) == Some(&'.') {
        if let Some(e2) = match_ci_word(chars, end + 1, "exe") {
            end = e2;
        }
    }
    if command_boundary {
        win_command_boundary(chars, end)
    } else {
        win_simple_boundary(chars, end)
    }
}

fn match_win_simple(chars: &[char], pos: usize, command_boundary: bool) -> bool {
    for h in WIN_SIMPLE_HEADS {
        if let Some(end) = match_win_head(chars, pos, h) {
            let ok = if command_boundary {
                win_command_boundary(chars, end)
            } else {
                win_simple_boundary(chars, end)
            };
            if ok {
                return true;
            }
        }
    }
    match_cipher_w(chars, pos, command_boundary)
}

/// `(?:invoke-expression|iex)\s*+\(` (DENY_TEXT shape; COMMAND shape lacks `\s*+`).
fn match_iex_paren(chars: &[char], pos: usize, allow_spaces: bool) -> bool {
    for h in ["invoke-expression", "iex"] {
        if let Some(mut end) = match_ci_word(chars, pos, h) {
            if allow_spaces {
                end = skip_py_spaces(chars, end);
            }
            if chars.get(end) == Some(&'(') {
                return true;
            }
        }
    }
    false
}

/// `\[scriptblock\]::create\s*+\(`.
fn match_scriptblock(chars: &[char], pos: usize) -> bool {
    let mut p = pos;
    if chars.get(p) != Some(&'[') {
        return false;
    }
    p += 1;
    let Some(e) = match_ci_word(chars, p, "scriptblock") else {
        return false;
    };
    p = e;
    if chars.get(p) != Some(&']') || chars.get(p + 1) != Some(&':') || chars.get(p + 2) != Some(&':') {
        return false;
    }
    p += 3;
    let Some(e) = match_ci_word(chars, p, "create") else {
        return false;
    };
    p = skip_py_spaces(chars, e);
    chars.get(p) == Some(&'(')
}

/// `format(\.com|\.exe)?\s+(?:[a-z]:|/)`.
fn match_format(chars: &[char], pos: usize) -> bool {
    let Some(mut end) = match_ci_word(chars, pos, "format") else {
        return false;
    };
    if chars.get(end) == Some(&'.') {
        if let Some(e2) = match_ci_word(chars, end + 1, "com").or_else(|| match_ci_word(chars, end + 1, "exe")) {
            end = e2;
        }
    }
    let j = skip_py_spaces(chars, end);
    if j == end {
        return false;
    }
    // `[a-z]:` (fold letters) or `/`.
    if chars.get(j) == Some(&'/') {
        return true;
    }
    j + 1 < chars.len() && is_fold_letter(chars[j]) && chars[j + 1] == ':'
}

/// `sc(\.exe)?\s+delete\b` and friends.
fn match_sc_reg_vssadmin(chars: &[char], pos: usize) -> bool {
    for (tool, verbs) in [
        ("sc", &["delete"][..]),
        ("reg", &["delete", "import", "restore"][..]),
        ("vssadmin", &["delete"][..]),
    ] {
        let Some(mut end) = match_ci_word(chars, pos, tool) else {
            continue;
        };
        if chars.get(end) == Some(&'.') {
            if let Some(e2) = match_ci_word(chars, end + 1, "exe") {
                end = e2;
            }
        }
        let j = skip_py_spaces(chars, end);
        if j == end {
            continue;
        }
        for v in verbs {
            if let Some(e2) = match_ci_word(chars, j, v) {
                if word_end_at(chars, e2) {
                    return true;
                }
            }
        }
    }
    false
}

/// `wmic(\.exe)?\s++shadowcopy\b[^;&|\r\n]*?\bdelete\b`.
fn match_wmic_shadowcopy(chars: &[char], pos: usize) -> bool {
    let Some(mut end) = match_ci_word(chars, pos, "wmic") else {
        return false;
    };
    if chars.get(end) == Some(&'.') {
        if let Some(e2) = match_ci_word(chars, end + 1, "exe") {
            end = e2;
        }
    }
    let mut j = skip_py_spaces(chars, end);
    if j == end {
        return false;
    }
    let Some(e2) = match_ci_word(chars, j, "shadowcopy") else {
        return false;
    };
    if !word_end_at(chars, e2) {
        return false;
    }
    j = e2;
    while j < chars.len() && !matches!(chars[j], ';' | '&' | '|' | '\r' | '\n') {
        if let Some(e3) = match_ci_word(chars, j, "delete") {
            if word_start_at(chars, j) && word_end_at(chars, e3) {
                return true;
            }
        }
        j += 1;
    }
    false
}

/// PowerShell dash: `-`, `/`, en/em dash, horizontal bar.
fn is_ps_dash(c: char) -> bool {
    matches!(c, '-' | '/' | '\u{2013}' | '\u{2014}' | '\u{2015}')
}

/// `-EncodedCommand` in any shortened form PowerShell accepts:
/// `e(?:c|n(?:c(?:o(?:d(?:ed?\w*+)?)?)?)?)?`, with optional quotes around,
/// then `[\s'",:]` boundary. Returns the end of the switch (before boundary).
fn match_ps_encoded(chars: &[char], pos: usize) -> Option<usize> {
    // DASH already consumed by caller? No: caller passes pos AT the dash.
    if !chars.get(pos).is_some_and(|&c| is_ps_dash(c)) {
        return None;
    }
    let mut j = pos + 1;
    if matches!(chars.get(j), Some('"' | '\'')) {
        j += 1;
    }
    // `e` then optional tail.
    if !chars.get(j).is_some_and(|&c| fold_equiv('e', c)) {
        return None;
    }
    j += 1;
    // Optional: `c` | `nc[od[ed?[word]*]]`.
    if chars.get(j).is_some_and(|&c| fold_equiv('c', c)) {
        j += 1;
    } else if chars.get(j).is_some_and(|&c| fold_equiv('n', c)) {
        j += 1;
        if chars.get(j).is_some_and(|&c| fold_equiv('c', c)) {
            j += 1;
            if chars.get(j).is_some_and(|&c| fold_equiv('o', c)) {
                j += 1;
                if chars.get(j).is_some_and(|&c| fold_equiv('d', c)) {
                    j += 1;
                    if chars.get(j).is_some_and(|&c| fold_equiv('e', c)) {
                        j += 1;
                        if chars.get(j).is_some_and(|&c| fold_equiv('d', c)) {
                            j += 1;
                        }
                    }
                    while j < chars.len() && is_py_word(chars[j]) {
                        j += 1;
                    }
                }
            }
        }
    }
    if matches!(chars.get(j), Some('"' | '\'')) {
        j += 1;
    }
    // Boundary `(?=[\s'",:])` — required (NOT end-of-text!).
    if chars.get(j).is_some_and(|&c| is_py_space(c) || matches!(c, '\'' | '"' | ',' | ':')) {
        Some(j)
    } else {
        None
    }
}

fn fold_ascii_char(c: char) -> char {
    match c {
        '\u{130}' | '\u{131}' => 'i',
        '\u{17f}' => 's',
        '\u{212a}' => 'k',
        other => other.to_ascii_lowercase(),
    }
}

/// Valued-switch names before a pwsh `-enc`: `ep|ex*|w*|v*|o*|if|inp*|psc*|
/// config*|custom*|settings*` (prefix-matched), each with a value.
fn match_ps_valued_name(chars: &[char], pos: usize) -> Option<usize> {
    // Returns end of the NAME (value parsed by caller).
    let mut j = pos;
    while j < chars.len() && is_py_word(chars[j]) {
        j += 1;
    }
    if j == pos {
        return None;
    }
    let low: String = chars[pos..j].iter().copied().map(fold_ascii_char).collect();
    let ok = low == "ep"
        || low == "if"
        || low.starts_with("ex")
        || low.starts_with("w")
        || low.starts_with("v")
        || low.starts_with("o")
        || low.starts_with("inp")
        || low.starts_with("psc")
        || low.starts_with("config")
        || low.starts_with("custom")
        || low.starts_with("settings");
    ok.then_some(j)
}

/// A switch value: quoted string or bare non-separator token.
fn match_ps_value(chars: &[char], pos: usize) -> Option<usize> {
    let j = skip_py_spaces(chars, pos);
    if j == pos {
        return None;
    }
    match chars.get(j) {
        Some('"') => {
            let mut k = j + 1;
            while k < chars.len() && chars[k] != '"' && chars[k] != '\r' && chars[k] != '\n' {
                k += 1;
            }
            (chars.get(k) == Some(&'"')).then_some(k + 1)
        }
        Some('\'') => {
            let mut k = j + 1;
            while k < chars.len() && chars[k] != '\'' && chars[k] != '\r' && chars[k] != '\n' {
                k += 1;
            }
            (chars.get(k) == Some(&'\'')).then_some(k + 1)
        }
        _ => {
            // `[^\s;&|()<>"'/-][^\s;&|()<>"']*+`: first char not sep/dash.
            if j < chars.len()
                && !is_py_space(chars[j])
                && !matches!(chars[j], ';' | '&' | '|' | '(' | ')' | '<' | '>' | '"' | '\'' | '/' | '-')
            {
                let mut k = j + 1;
                while k < chars.len()
                    && !is_py_space(chars[k])
                    && !matches!(chars[k], ';' | '&' | '|' | '(' | ')' | '<' | '>' | '"' | '\'' | '/' | '-')
                {
                    k += 1;
                }
                Some(k)
            } else {
                None
            }
        }
    }
}

/// `(?:powershell|pwsh)(?:\.exe)?['"]?ARGS_SEP++(switches)*ENCODED`
/// with optional drive path. `pos` is at the (optional) path start... no:
/// caller passes pos at the pwsh word OR path; handled here.
fn match_pwsh_encoded(chars: &[char], pos: usize) -> bool {
    let mut j = pos;
    // Optional drive path: `[a-z]:(?:[^"\r\n\\/:]*+[\/])*+`
    if j + 1 < chars.len() && is_fold_letter(chars[j]) && chars[j + 1] == ':' {
        let mut k = j + 2;
        loop {
            let mut m = k;
            while m < chars.len()
                && chars[m] != '"'
                && chars[m] != '\r'
                && chars[m] != '\n'
                && chars[m] != '\\'
                && chars[m] != '/'
                && chars[m] != ':'
            {
                m += 1;
            }
            if m < chars.len() && (chars[m] == '\\' || chars[m] == '/') {
                k = m + 1;
            } else {
                break;
            }
        }
        // Only take the path if it consumed at least to a slash... the
        // pattern requires zero or more segments; take maximal.
        j = k;
    }
    // `powershell|pwsh`, `.exe`?, quote?
    let pwsh_end = match_pwsh_word_bare(chars, j);
    let Some(mut p) = pwsh_end else {
        return false;
    };
    // Optional quote before ARGS_SEP++; if consuming the quote leaves zero ARGS_SEP chars,
    // let ARGS_SEP++ consume that quote instead (matches `['"]?[\s'",@(]++`, e.g. `powershell"-enc AAAA`).
    let q_start = if matches!(chars.get(p), Some('"' | '\'')) {
        let after_q = p + 1;
        if after_q < chars.len()
            && (is_py_space(chars[after_q])
                || matches!(chars[after_q], '\'' | '"' | ',' | '@' | '('))
        {
            after_q
        } else {
            p
        }
    } else {
        p
    };
    p = q_start;
    // ARGS_SEP++ (≥1 of space/'"/,@/().
    let mut q = p;
    while q < chars.len()
        && (is_py_space(chars[q]) || matches!(chars[q], '\'' | '"' | ',' | '@' | '('))
    {
        q += 1;
    }
    if q == p {
        return false;
    }
    p = q;
    // Switches: `(?:(?!ENCODED)DASH(VALUED|[\w:]+)ARGS_SEP++)*+`
    loop {
        // Stop if ENCODED starts here (negative lookahead).
        if match_ps_encoded(chars, p).is_some() {
            break;
        }
        if !chars.get(p).is_some_and(|&c| is_ps_dash(c)) {
            break;
        }
        // Valued or plain word.
        let after_dash = p + 1;
        let mut r = None;
        if let Some(ne) = match_ps_valued_name(chars, after_dash) {
            r = match_ps_value(chars, ne);
        }
        if r.is_none() {
            // `[\w:]++`
            let mut k = after_dash;
            while k < chars.len() && (is_py_word(chars[k]) || chars[k] == ':') {
                k += 1;
            }
            if k > after_dash {
                r = Some(k);
            }
        }
        let Some(r) = r else { break };
        let s = skip_args_sep(chars, r);
        if s == r {
            break;
        }
        p = s;
    }
    // Final ENCODED switch.
    match_ps_encoded(chars, p).is_some()
}

/// Bare `powershell|pwsh` (+ `.exe`?) with NO trailing boundary check.
/// (Callers handle what follows.)
fn match_pwsh_word_bare(chars: &[char], pos: usize) -> Option<usize> {
    for base in ["powershell", "pwsh"] {
        if let Some(mut end) = match_ci_word(chars, pos, base) {
            if chars.get(end) == Some(&'.') {
                if let Some(e2) = match_ci_word(chars, end + 1, "exe") {
                    end = e2;
                }
            }
            return Some(end);
        }
    }
    None
}

fn skip_args_sep(chars: &[char], mut pos: usize) -> usize {
    while pos < chars.len()
        && (is_py_space(chars[pos]) || matches!(chars[pos], '\'' | '"' | ',' | '@' | '('))
    {
        pos += 1;
    }
    pos
}

/// `(?:set|add)-mppreference\b...-exclusion*|-d*(not false)` (DENY arm).
fn match_defender_off(chars: &[char], pos: usize) -> bool {
    // `(?:set|add)-mppreference\b`
    let Some(mut j) = match_ci_word(chars, pos, "set")
        .or_else(|| match_ci_word(chars, pos, "add"))
    else {
        return false;
    };
    if chars.get(j) != Some(&'-') {
        return false;
    }
    j += 1;
    let Some(e) = match_ci_word(chars, j, "mppreference") else {
        return false;
    };
    if !word_end_at(chars, e) {
        return false;
    }
    // `[^;&|\r\n]*?\s[-–—―]` then the switch. Try each dash position.
    let mut k = e;
    while k < chars.len() && !matches!(chars[k], ';' | '&' | '|' | '\r' | '\n') {
        // Need whitespace before the dash (the `\s` in the pattern).
        if (chars[k] == '-' || chars[k] == '–' || chars[k] == '—' || chars[k] == '―')
            && k > e
            && is_py_space(chars[k - 1])
            && match_defender_switch(chars, k + 1)
        {
            return true;
        }
        k += 1;
    }
    false
}

/// `exclusion\w*+` or `d(?!e[bf])\w*+` + not-false guard.
fn match_defender_switch(chars: &[char], pos: usize) -> bool {
    // Exclusion arm.
    if let Some(mut end) = match_ci_word(chars, pos, "exclusion") {
        while end < chars.len() && is_py_word(chars[end]) {
            end += 1;
        }
        return true;
    }
    // d-arm with guards.
    if !chars.get(pos).is_some_and(|&c| fold_equiv('d', c)) {
        return false;
    }
    // `(?!e[bf])`: not followed by e+[bf].
    if pos + 2 < chars.len()
        && fold_equiv('e', chars[pos + 1])
        && (fold_equiv('b', chars[pos + 2]) || fold_equiv('f', chars[pos + 2]))
    {
        return false;
    }
    let mut end = pos + 1;
    while end < chars.len() && is_py_word(chars[end]) {
        end += 1;
    }
    // False-value guard: `(?!(?::|\s++)['"]?(?:\$false|false|0)['"]?(?=[\s;&|)]|$))`.
    let mut k = end;
    if chars.get(k) == Some(&':') {
        k += 1;
    } else {
        let s = skip_py_spaces(chars, k);
        if s == k {
            return true;
        }
        k = s;
    }
    if matches!(chars.get(k), Some('"' | '\'')) {
        k += 1;
    }
    for falsy in ["$false", "false", "0"] {
        if let Some(e2) = match_ci_word(chars, k, falsy) {
            let mut m = e2;
            if matches!(chars.get(m), Some('"' | '\'')) {
                m += 1;
            }
            if m >= chars.len() || is_py_space(chars[m]) || matches!(chars[m], ';' | '&' | '|' | ')') {
                return false; // explicitly false: not a turn-off (asks instead).
            }
        }
    }
    true
}

/// `=\s*+(?:invoke-expression|iex)(?=[\s(])` tail.
fn match_eq_iex(chars: &[char]) -> bool {
    let mut i = 0;
    while i < chars.len() {
        if chars[i] == '=' {
            let j = skip_py_spaces(chars, i + 1);
            for h in ["invoke-expression", "iex"] {
                if let Some(end) = match_ci_word(chars, j, h) {
                    if end < chars.len() && (is_py_space(chars[end]) || chars[end] == '(') {
                        return true;
                    }
                }
            }
        }
        i += 1;
    }
    false
}

/// Separator chars that start a command position (DENY_TEXT/COMMAND shape).
fn is_win_sep(c: char) -> bool {
    matches!(c, ';' | '&' | '|' | '(' | '{' | '\'' | '"' | '\r' | '\n')
}

/// `@?path?` then any COMMAND arm at `pos`. `command_boundary` selects the
/// COMMAND/LAUNCH `(?=[\s/;&"']|,drive|$)` vs DENY_TEXT `(?=[\s/;"']|$)`.
/// `allow_pwsh_simple_e` selects the COMMAND pwsh arm
/// (`\s+(?:-\w+\s+)*-e(nc(odedcommand)?)?\s`) instead of the full
/// PS_RUNS_ENCODED arm (used by DENY_TEXT).
fn match_win_command_at(chars: &[char], pos: usize, command_boundary: bool, pwsh_arm: PwshArm) -> bool {
    // Candidate starts: directly, or after `@`, or after a path.
    let mut starts = vec![pos];
    let mut p = pos;
    if chars.get(p) == Some(&'@') {
        p += 1;
        starts.push(p);
    }
    // Optional drive/env prefix + path chars + [\/].
    let mut q = p;
    if q + 1 < chars.len() && is_fold_letter(chars[q]) && chars[q + 1] == ':' {
        q += 2;
    } else if chars.get(q) == Some(&'$') {
        // `$env:\w+` or `${env:\w+}`.
        let mut r = q + 1;
        let braced = chars.get(r) == Some(&'{');
        if braced {
            r += 1;
        }
        if match_ci_word(chars, r, "env").is_some_and(|e| {
            r = e;
            chars.get(r) == Some(&':')
        }) {
            r += 1;
            let begin = r;
            while r < chars.len() && is_py_word(chars[r]) {
                r += 1;
            }
            if r > begin && (!braced || chars.get(r) == Some(&'}')) {
                q = r + usize::from(braced);
            }
        }
    }
    // Path chars: push after EVERY `[\/]` (matches greedy regex backtracking, e.g. `C:\mytools\rd/sx`).
    let mut k = q;
    while k < chars.len()
        && !is_py_space(chars[k])
        && !matches!(chars[k], ';' | '&' | '|' | '(' | ')' | '{' | '}' | '<' | '>' | '\'' | '"' | ':')
    {
        if chars[k] == '\\' || chars[k] == '/' {
            starts.push(k + 1);
        }
        k += 1;
    }
    for s in starts {
        if match_win_heads(chars, s, command_boundary, pwsh_arm) {
            return true;
        }
    }
    false
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum PwshArm {
    /// Full PS_RUNS_ENCODED (DENY_TEXT / ANYWHERE).
    Encoded,
    /// Simple `-e` arm (COMMAND / LAUNCH tail).
    SimpleE,
}

fn match_win_heads(chars: &[char], pos: usize, command_boundary: bool, pwsh_arm: PwshArm) -> bool {
    if match_win_simple(chars, pos, command_boundary) {
        return true;
    }
    if match_iex_paren(chars, pos, !command_boundary) {
        // DENY_TEXT/ANYWHERE allow `\s*+\(`; COMMAND needs `\(` directly.
        return true;
    }
    if match_scriptblock(chars, pos) {
        return true;
    }
    if match_format(chars, pos) {
        return true;
    }
    if match_sc_reg_vssadmin(chars, pos) {
        return true;
    }
    if match_wmic_shadowcopy(chars, pos) {
        return true;
    }
    match pwsh_arm {
        PwshArm::Encoded => {
            if match_pwsh_encoded(chars, pos) {
                return true;
            }
        }
        PwshArm::SimpleE => {
            if match_pwsh_simple_e(chars, pos) {
                return true;
            }
        }
    }
    false
}

/// COMMAND/LAUNCH pwsh arm: `(?:powershell|pwsh)(?:\.exe)?\s+(?:-\w+\s+)*`
/// + `-e(nc(odedcommand)?)?\s`.
fn match_pwsh_simple_e(chars: &[char], pos: usize) -> bool {
    let Some(j0) = match_pwsh_word_bare(chars, pos) else {
        return false;
    };
    // Required spaces right after the word (acts as the boundary).
    let s = skip_py_spaces(chars, j0);
    if s == j0 {
        return false;
    }
    let mut j = s;
    // `(?:-\w+\s+)*`
    loop {
        if chars.get(j) != Some(&'-') {
            break;
        }
        let mut k = j + 1;
        let begin = k;
        while k < chars.len() && is_py_word(chars[k]) {
            k += 1;
        }
        if k == begin {
            break;
        }
        let s2 = skip_py_spaces(chars, k);
        if s2 == k {
            break;
        }
        j = s2;
    }
    // `-e(nc(odedcommand)?)?\s`
    if chars.get(j) != Some(&'-') {
        return false;
    }
    j += 1;
    if !chars.get(j).is_some_and(|&c| fold_equiv('e', c)) {
        return false;
    }
    j += 1;
    // `-e(nc(odedcommand)?)?\s`: tails "", "nc", "ncodedcommand".
    for tail in ["ncodedcommand", "nc", ""] {
        if tail.is_empty() {
            // bare `-e`: needs trailing space.
            if j < chars.len() && is_py_space(chars[j]) {
                return true;
            }
            continue;
        }
        let mut k = j;
        let mut ok = true;
        for pc in tail.chars() {
            if !chars.get(k).is_some_and(|&c| fold_equiv(pc, c)) {
                ok = false;
                break;
            }
            k += 1;
        }
        if ok && k < chars.len() && is_py_space(chars[k]) {
            return true;
        }
    }
    false
}

/// Shell words starting a Windows shell wrapper (ci).
fn match_win_shell_word(chars: &[char], pos: usize) -> Option<usize> {
    // `\b(?:cmd|powershell|pwsh)(?:\.exe)?|%comspec%|\$env:comspec\b|\$\{env:comspec\}`
    for w in ["powershell", "pwsh", "cmd"] {
        if let Some(mut end) = match_ci_word(chars, pos, w) {
            if !word_start_at(chars, pos) {
                continue;
            }
            if chars.get(end) == Some(&'.') {
                if let Some(e2) = match_ci_word(chars, end + 1, "exe") {
                    end = e2;
                }
            }
            return Some(end);
        }
    }
    if chars.get(pos) == Some(&'%') {
        if let Some(end) = match_ci_word(chars, pos + 1, "comspec") {
            if chars.get(end) == Some(&'%') {
                return Some(end + 1);
            }
        }
        return None;
    }
    if chars.get(pos) == Some(&'$') {
        let mut p = pos + 1;
        let braced = chars.get(p) == Some(&'{');
        if braced {
            p += 1;
        }
        if let Some(e) = match_ci_word(chars, p, "env:comspec") {
            p = e;
            if braced {
                if chars.get(p) != Some(&'}') {
                    return None;
                }
                p += 1;
            } else if !word_end_at(chars, p) {
                return None;
            }
            return Some(p);
        }
    }
    None
}

/// A command word (for the "switch is never a command word" guard).
/// `WIN_COMMANDS`-ish: simple heads + format|sc|reg|vssadmin|wmic (+ .exe/.com).
fn is_win_command_word_at(chars: &[char], pos: usize) -> bool {
    for h in WIN_SIMPLE_HEADS.iter().chain(&["format", "sc", "reg", "vssadmin", "wmic"]) {
        if let Some(mut end) = match_ci_word(chars, pos, h) {
            if chars.get(end) == Some(&'.') {
                if let Some(e2) = match_ci_word(chars, end + 1, "exe")
                    .or_else(|| match_ci_word(chars, end + 1, "com"))
                {
                    end = e2;
                }
            }
            if word_end_at(chars, end) {
                return true;
            }
        }
    }
    false
}

/// Skip shell-wrapper switches after a shell word; returns candidate ends.
/// `(?:ARGS_SEP*+(?:-VALUED|[/-](?!COMMANDS)[\w:]++))++\s*+` etc.
fn skip_shell_switches(chars: &[char], pos: usize) -> Vec<usize> {
    // Returns ends after ≥0 switches + trailing spaces (tried longest-first
    // by the caller via multiple candidates).
    let mut ends = vec![];
    let mut p = pos;
    // Alternative: bare spaces (no switches).
    let s0 = skip_py_spaces(chars, p);
    if s0 != p {
        ends.push(s0);
    }
    // Switch runs.
    loop {
        // ARGS_SEP*: spaces/quotes/commas/@/(.
        let mut q = p;
        while q < chars.len()
            && (is_py_space(chars[q]) || matches!(chars[q], '\'' | '"' | ',' | '@' | '('))
        {
            q += 1;
        }
        // Valued switch or plain switch.
        let mut r = None;
        if chars.get(q) == Some(&'-') {
            // Try valued: name + spaces + value (and also keep plain-switch branch for e.g. `-Version '/c rd ...'`).
            let mut plain_alt = None;
            if let Some(ne) = match_ps_valued_name(chars, q + 1) {
                if let Some(ve) = match_ps_value(chars, ne) {
                    if !is_win_command_word_at(chars, q + 1) {
                        plain_alt = Some(ne);
                    }
                    r = Some(ve);
                }
            }
            if let Some(alt) = plain_alt {
                ends.extend(skip_shell_switches(chars, alt));
            }
            // Plain: `[/-](?!COMMANDS)[\w:]++`, or `[/-][\w:]++` followed by `\s++`
            // (matches pypatterns.rs WINDOWS_DENY_TEXT second branch e.g. `powershell -sc .\rd /s x`).
            if r.is_none() {
                let mut k = q + 1;
                let begin = k;
                while k < chars.len() && (is_py_word(chars[k]) || chars[k] == ':') {
                    k += 1;
                }
                if k > begin
                    && (!is_win_command_word_at(chars, begin)
                        || chars.get(k).is_some_and(|&c| is_py_space(c)))
                {
                    r = Some(k);
                }
            }
        } else if chars.get(q) == Some(&'/') {
            let mut k = q + 1;
            let begin = k;
            while k < chars.len() && (is_py_word(chars[k]) || chars[k] == ':') {
                k += 1;
            }
            if k > begin && !is_win_command_word_at(chars, begin) {
                r = Some(k);
            }
        }
        let Some(r) = r else { break };
        // Trailing spaces after the switch run.
        let s = skip_py_spaces(chars, r);
        ends.push(s);
        if s == r {
            // No progress guard (possessive anyway).
            p = r.max(q + 1);
        } else {
            p = s;
        }
        if p >= chars.len() {
            break;
        }
    }
    ends
}

/// Launcher word: `start-process|saps|start` + boundary.
fn match_launcher_word(chars: &[char], pos: usize) -> Option<usize> {
    for w in ["start-process", "saps", "start"] {
        if let Some(end) = match_ci_word(chars, pos, w) {
            if word_end_at(chars, end) {
                return Some(end);
            }
        }
    }
    None
}

/// Launcher switches + trailing spaces + optional quote; returns end positions.
fn skip_launcher_switches(chars: &[char], pos: usize) -> Vec<usize> {
    // `(?:\s++(?:[-/](?:verb|wi|wo|cr|red|d...)\s++value|[-/][\w:]++|"[^"\r\n]*+"))*+\s++['"]?`
    let mut ends = vec![];
    let mut p = pos;
    loop {
        let s = skip_py_spaces(chars, p);
        if s == p {
            break;
        }
        let mut r = None;
        // Valued launcher switch?
        if chars.get(s).is_some_and(|&c| c == '-' || c == '/') {
            if let Some(ne) = match_launcher_valued_name(chars, s + 1) {
                if let Some(ve) = match_launcher_value(chars, ne) {
                    r = Some(ve);
                }
            }
            if r.is_none() {
                let mut k = s + 1;
                let begin = k;
                while k < chars.len() && (is_py_word(chars[k]) || chars[k] == ':') {
                    k += 1;
                }
                if k > begin {
                    r = Some(k);
                }
            }
        } else if chars.get(s) == Some(&'"') {
            let mut k = s + 1;
            while k < chars.len() && chars[k] != '"' && chars[k] != '\r' && chars[k] != '\n' {
                k += 1;
            }
            if chars.get(k) == Some(&'"') {
                r = Some(k + 1);
            }
        }
        let Some(r) = r else { break };
        p = r;
    }
    let s = skip_py_spaces(chars, p);
    if s != p {
        ends.push(s);
        if matches!(chars.get(s), Some('"' | '\'')) {
            ends.push(s + 1);
        }
    }
    ends
}

/// Launcher valued names: `verb|wi*|wo*|cr*|red*|d` (+ word chars).
fn match_launcher_valued_name(chars: &[char], pos: usize) -> Option<usize> {
    let mut k = pos;
    while k < chars.len() && is_py_word(chars[k]) {
        k += 1;
    }
    if k == pos {
        return None;
    }
    let name: String = chars[pos..k].iter().collect();
    let low = name.to_ascii_lowercase();
    // ...only if ASCII (non-ASCII never matches these prefixes anyway).
    if !name.is_ascii() {
        return None;
    }
    let ok = low == "verb"
        || low == "d"
        || low.starts_with("wi")
        || low.starts_with("wo")
        || low.starts_with("cr")
        || low.starts_with("red");
    ok.then_some(k)
}

/// Launcher switch value: quoted string or bare token.
fn match_launcher_value(chars: &[char], pos: usize) -> Option<usize> {
    let s = skip_py_spaces(chars, pos);
    if s == pos {
        return None;
    }
    match chars.get(s) {
        Some('"') => {
            let mut k = s + 1;
            while k < chars.len() && chars[k] != '"' && chars[k] != '\r' && chars[k] != '\n' {
                k += 1;
            }
            (chars.get(k) == Some(&'"')).then_some(k + 1)
        }
        Some('\'') => {
            let mut k = s + 1;
            while k < chars.len() && chars[k] != '\'' && chars[k] != '\r' && chars[k] != '\n' {
                k += 1;
            }
            (chars.get(k) == Some(&'\'')).then_some(k + 1)
        }
        _ => {
            // `[^\s;&|()<>"'/-][^\s]*+`
            if s < chars.len()
                && !is_py_space(chars[s])
                && !matches!(chars[s], ';' | '&' | '|' | '(' | ')' | '<' | '>' | '"' | '\'' | '/' | '-')
            {
                let mut k = s + 1;
                while k < chars.len() && !is_py_space(chars[k]) {
                    k += 1;
                }
                Some(k)
            } else {
                None
            }
        }
    }
}

/// `_START_AFTER`: `@|=\s*+|\b(?:do|call|else)\s++|\bif\s[^;&|\r\n]{0,256}?\s`
/// ending exactly at `pos`. Returns true if a start-after keyword ends at pos.
fn has_start_after_before(chars: &[char], pos: usize) -> bool {
    if pos == 0 {
        return false;
    }
    // `@`: ends right before (the launcher follows after optional spaces?
    // No: pattern is `@` directly + launcher... `_START_AFTER` + `_WIN_START_WORD`
    // and _WIN_START_WORD = `start...` — but between them? Looking at the shape:
    // `|{_START_AFTER}{_WIN_START_WORD}` — direct adjacency except `=\s*+` and
    // `\s++` inside the keyword alternatives. `@` directly abuts; `=` allows
    // spaces; do/call/else require spaces; if-window requires trailing space.
    // Walk back over spaces first (for the space-requiring forms), then test.
    let mut q = pos;
    while q > 0 && is_py_space(chars[q - 1]) {
        q -= 1;
    }
    // `@` directly before launcher (no spaces needed, but spaces were skipped above too?).
    // `@ start`: after skipping spaces, chars[q-1]=='@' → match.
    if q > 0 && chars[q - 1] == '@' {
        return true;
    }
    // `=` + spaces: chars[q-1]=='=' → match (spaces already skipped).
    if q > 0 && chars[q - 1] == '=' {
        return true;
    }
    // do/call/else + spaces: word before the spaces.
    for kw in ["do", "call", "else"] {
        let start = q.saturating_sub(kw.len());
        if q >= kw.len() && match_ci_word(chars, start, kw) == Some(q) && word_start_at(chars, start) && pos > q {
            return true;
        }
    }
    // `if` + up-to-256 non-sep chars + spaces: find `if` word within window.
    let win_start = q.saturating_sub(256 + 2);
    let mut k = q;
    // scan back over [^;&|\r\n] (non-greedy `*?` = shortest: nearest `if`).
    while k > win_start && !matches!(chars[k - 1], ';' | '&' | '|' | '\r' | '\n') {
        k -= 1;
        if match_ci_word(chars, k, "if") == Some(k + 2) && word_start_at(chars, k) && word_end_at(chars, k + 2) && pos > q {
            return true;
        }
    }
    false
}

/// Skip spaces + invisible marks (the `(?:\s|marks)*+` gap).
fn skip_gap(chars: &[char], mut pos: usize) -> usize {
    // Python `re.I` folds U+0345 (in INVISIBLE_MARKS) with U+0399, U+03B9, U+1FBE.
    while pos < chars.len()
        && (is_py_space(chars[pos])
            || is_deny_mark(chars[pos])
            || matches!(chars[pos], '\u{0399}' | '\u{03B9}' | '\u{1FBE}'))
    {
        pos += 1;
    }
    pos
}

/// Main WINDOWS_DENY_TEXT shape (no Defender arm here; separate).
/// Tries every command start: text start, after separators, after shell
/// wrappers, after start-launchers (with or without start-after keywords).
fn match_windows_deny_main(chars: &[char]) -> bool {
    // Candidate starts.
    let mut starts = vec![0usize];
    for (i, &c) in chars.iter().enumerate() {
        if is_win_sep(c) {
            starts.push(i + 1);
        }
    }
    // Shell wrappers anywhere (they carry their own \b/% guards).
    let mut i = 0;
    while i < chars.len() {
        if let Some(end) = match_win_shell_word(chars, i) {
            // Optional quote after shell word.
            let mut p = end;
            if matches!(chars.get(p), Some('"' | '\'')) {
                p += 1;
            }
            for s in skip_shell_switches(chars, p) {
                starts.push(s);
            }
            i = end;
        } else {
            i += 1;
        }
    }
    // Bare launchers with start-after keywords.
    let mut i = 0;
    while i < chars.len() {
        if let Some(end) = match_launcher_word(chars, i) {
            if word_start_at(chars, i) && has_start_after_before(chars, i) {
                for s in skip_launcher_switches(chars, end) {
                    starts.push(s);
                }
            }
        }
        i += 1;
    }
    starts.sort_unstable();
    starts.dedup();
    for s in starts {
        if s > chars.len() {
            continue;
        }
        let j = skip_gap(chars, s);
        // With and without consuming a launcher here.
        let mut positions = vec![j];
        if let Some(end) = match_launcher_word(chars, j) {
            if word_start_at(chars, j) {
                // Launcher after a prefix needs no extra guard (prefix checked).
                // But: bare `start` mid-prose after a SPACE-start? starts only
                // come from ^/sep/shell/start-after, so a launcher here always
                // had a valid prefix. Exception: start==after-sep where sep is
                // a QUOTE: `"start del"`?? sep `"` → start → COMMAND?! Hmm:
                // `"start del x"`: PREFIX `"` (in sep class!) then launcher
                // then del → MATCH. Is that Python's behavior? PREFIX class
                // includes quotes → yes, faithful.
                for e in skip_launcher_switches(chars, end) {
                    positions.push(e);
                }
            }
        }
        for p in positions {
            if match_win_command_at(chars, p, false, PwshArm::Encoded) {
                return true;
            }
            if match_defender_off_at(chars, p) {
                return true;
            }
        }
    }
    // `=\s*+(iex)` tail.
    match_eq_iex(chars)
}

/// Defender arm needs no @?path? (it starts at set/add directly).
/// Called with the post-gap position (path stripping is harmless: a Defender
/// line has no path; but `@set-mppreference`?? The pattern has @?path? before
/// the group INCLUDING defender. Handle: strip @ and try.)
fn match_defender_off_at(chars: &[char], pos: usize) -> bool {
    let p = strip_at(chars, pos);
    // Path strip: reuse win_path_starts logic (defender words have no slashes,
    // but a path could precede: `C:\x\set-mppreference`?? pattern allows path
    // before ANY group arm. Try each path-split.)
    let mut starts = vec![p];
    let mut j = p;
    while j < chars.len()
        && !is_py_space(chars[j])
        && !matches!(chars[j], ';' | '&' | '|' | '(' | ')' | '{' | '}' | '<' | '>' | '\'' | '"' | ':')
    {
        if chars[j] == '\\' || chars[j] == '/' {
            starts.push(j + 1);
        }
        j += 1;
    }
    starts.into_iter().any(|s| match_defender_off(chars, s))
}

/// `set NAME=` value position (COMMAND shape): `set\s+(?:/[ap]\s+)?["']?[\w.#$@-]+=`.
/// Returns the position after `=`.
fn match_set_value_pos(chars: &[char], pos: usize) -> Option<usize> {
    if !match_ci_word(chars, pos, "set").is_some_and(|e| word_start_at(chars, pos) && word_end_at(chars, e)) {
        return None;
    }
    let mut j = pos + 3;
    j = skip_py_spaces(chars, j);
    // Optional `/[ap]` + spaces.
    if chars.get(j) == Some(&'/')
        && chars.get(j + 1).is_some_and(|&c| fold_equiv('a', c) || fold_equiv('p', c))
    {
        let s = skip_py_spaces(chars, j + 2);
        if s != j + 2 {
            j = s;
        }
    }
    if matches!(chars.get(j), Some('"' | '\'')) {
        j += 1;
    }
    let begin = j;
    while j < chars.len() && (is_py_word(chars[j]) || matches!(chars[j], '.' | '#' | '$' | '@' | '-')) {
        j += 1;
    }
    if j == begin || chars.get(j) != Some(&'=') {
        return None;
    }
    Some(j + 1)
}

/// COMMAND gap: `(?:[\s,;=]++|(?=/\w+\s))`.
fn skip_command_gap(chars: &[char], pos: usize) -> Option<usize> {
    let mut j = pos;
    while j < chars.len() && (is_py_space(chars[j]) || matches!(chars[j], ',' | ';' | '=')) {
        j += 1;
    }
    if j != pos {
        return Some(j);
    }
    // `(?=/\w+\s)`: lookahead only, no consume.
    if chars.get(j) == Some(&'/') {
        let mut k = j + 1;
        while k < chars.len() && is_py_word(chars[k]) {
            k += 1;
        }
        if k > j + 1 && k < chars.len() && is_py_space(chars[k]) {
            return Some(j);
        }
    }
    None
}

/// WINDOWS_DENY_COMMAND: cmd-style positions + `call` + `set=` + COMMAND2.
fn match_windows_deny_command(chars: &[char]) -> bool {
    let mut starts = vec![0usize];
    for (i, &c) in chars.iter().enumerate() {
        if is_win_sep(c) {
            starts.push(i + 1);
        }
    }
    // `\bcmd-shell + gap + switches*`.
    let mut i = 0;
    while i < chars.len() {
        let mut matched = false;
        for w in ["cmd", "powershell", "pwsh"] {
            if let Some(end) = match_ci_word(chars, i, w) {
                if !word_start_at(chars, i) {
                    continue;
                }
                let mut e2 = end;
                if chars.get(e2) == Some(&'.') {
                    if let Some(e3) = match_ci_word(chars, e2 + 1, "exe") {
                        e2 = e3;
                    }
                }
                // Gap then switches (each not a command word / not shell word).
                let mut p = match skip_command_gap(chars, e2) {
                    Some(p) => p,
                    None => continue,
                };
                loop {
                    // Stop at a switch that is a shell word (/cmd, -pwsh).
                    let mut q = p;
                    let is_dash = matches!(chars.get(q), Some('/' | '-'));
                    if !is_dash {
                        break;
                    }
                    q += 1;
                    let begin = q;
                    while q < chars.len() && is_py_word(chars[q]) {
                        q += 1;
                    }
                    if q == begin {
                        break;
                    }
                    let name: String = chars[begin..q].iter().collect();
                    let low = name.to_ascii_lowercase();
                    if ["cmd", "powershell", "pwsh"].contains(&low.as_str()) {
                        break;
                    }
                    // Must not be a command word.
                    if is_win_command_word_at(chars, begin) {
                        break;
                    }
                    let s = skip_py_spaces(chars, q);
                    if s == q {
                        break;
                    }
                    p = s;
                    starts.push(p);
                }
                starts.push(p);
                matched = true;
                i = end;
                break;
            }
        }
        if !matched {
            // `set NAME=` positions.
            if let Some(p) = match_set_value_pos(chars, i) {
                starts.push(p);
            }
            i += 1;
        }
    }
    starts.sort_unstable();
    starts.dedup();
    for s in starts {
        if s > chars.len() {
            continue;
        }
        let mut j = skip_py_spaces(chars, s);
        // Optional `call`.
        if match_ci_word(chars, j, "call").is_some_and(|e| word_start_at(chars, j) && word_end_at(chars, e)) {
            let e = j + 4;
            j = skip_py_spaces(chars, e);
        }
        if match_win_command_at(chars, j, true, PwshArm::SimpleE) {
            return true;
        }
    }
    false
}

/// LAUNCH valued-switch names: `w*|ex*|ep|arg*|ve?|ver*|in(p*)?|if|o(out*)?|
/// of|conf*|psc*|settings*|custom*|ea|cp`.
fn match_launch_valued_name(chars: &[char], pos: usize) -> Option<usize> {
    let mut k = pos;
    while k < chars.len() && is_py_word(chars[k]) {
        k += 1;
    }
    if k == pos || !chars[pos].is_ascii_alphabetic() {
        return None;
    }
    let name: String = chars[pos..k].iter().collect();
    let low = name.to_ascii_lowercase();
    let ok = low == "ep"
        || low == "if"
        || low == "of"
        || low == "ea"
        || low == "cp"
        || low == "ve"
        || low.starts_with("ex")
        || low.starts_with("arg")
        || low.starts_with("ver")
        || low == "in"
        || low.starts_with("inp")
        || (low.starts_with('w') && low != "wmic")
        || low.starts_with('o')
        || low.starts_with("conf")
        || low.starts_with("psc")
        || low.starts_with("settings")
        || low.starts_with("custom");
    // NOTE: `w` alone excluded? Pattern `w\w*` includes bare `w`. `wmic` check
    // above is wrong — remove: `w\w*` matches "wmic" too. Fix below.
    let _ = ok;
    let low: String = chars[pos..k].iter().copied().map(fold_ascii_char).collect();
    let ok = low == "ep"
        || low == "if"
        || low == "of"
        || low == "ea"
        || low == "cp"
        || low == "ve"
        || low.starts_with("ex")
        || low.starts_with("arg")
        || low.starts_with("ver")
        || low == "in"
        || low.starts_with("inp")
        || low.starts_with('w')
        || low.starts_with('o')
        || low.starts_with("conf")
        || low.starts_with("psc")
        || low.starts_with("settings")
        || low.starts_with("custom");
    ok.then_some(k)
}

/// LAUNCH switch value (plain or quoted, never naming powershell, never
/// opening with a switch).
fn match_launch_value(chars: &[char], pos: usize, quoted_ok: bool) -> Option<usize> {
    // Three separator readings: value after sep; sep ending in colon + run;
    // colon-run as the value with next switch/command after.
    // Simplified faithfully: try (sep then value).
    let mut k = pos;
    let mut saw_sep = false;
    while k < chars.len() && (is_py_space(chars[k]) || chars[k] == ':') {
        saw_sep = true;
        k += 1;
    }
    if !saw_sep {
        return None;
    }
    match chars.get(k) {
        Some('"') | Some('\'') if quoted_ok => {
            let q = chars[k];
            // Value must not name powershell, nor open with a switch.
            let mut m = k + 1;
            while m < chars.len() && chars[m] != q && chars[m] != '\r' && chars[m] != '\n' {
                m += 1;
            }
            if chars.get(m) != Some(&q) {
                return None;
            }
            let inner: String = chars[k + 1..m].iter().collect();
            let low = inner.to_ascii_lowercase();
            if low.contains("powershell") || low.contains("pwsh") {
                return None;
            }
            let trimmed = inner.trim_start();
            if trimmed.starts_with('-') || trimmed.starts_with('/') {
                // Opens with a switch → passes on (not a value).
                return None;
            }
            let mut e = m + 1;
            while e < chars.len() && !is_py_space(chars[e]) && !matches!(chars[e], ';' | '&' | '|') {
                e += 1;
            }
            Some(e)
        }
        _ => {
            let mut m = k;
            while m < chars.len() && !is_py_space(chars[m]) && !matches!(chars[m], ';' | '&' | '|') {
                m += 1;
            }
            (m > k).then_some(m)
        }
    }
}

/// Skip LAUNCH switches from `pos`; `shell_kind` is "cmd" or "ps".
/// Returns ends after each switch (for trying the tail at each).
fn skip_launch_switches(chars: &[char], pos: usize, shell_kind: &str, encoded: bool) -> Vec<usize> {
    let mut ends = vec![];
    let mut p = pos;
    loop {
        // `(?!DASH shell\s)`: stop at a switch that is a shell word of own kind.
        let is_dash = chars.get(p).is_some_and(|&c| is_ps_dash(c));
        if !is_dash {
            break;
        }
        // Peek the word.
        let mut k = p + 1;
        let begin = k;
        while k < chars.len() && is_py_word(chars[k]) {
            k += 1;
        }
        if k == begin {
            break;
        }
        // Encoded form excluded from plain words when `encoded`.
        if encoded {
            let word: String = chars[begin..k].iter().collect();
            let low = word.to_ascii_lowercase();
            // `(?!(?:ec|e(n(c(o(d(e(d(c(o(m(m(a(n(d)?)?)?)?)?)?)?)?)?)?)?)?)?)(?:[\s:]|$)`
            // = word is an -e/encoded prefix.
            if is_encoded_prefix(&low) {
                break;
            }
        }
        let word: String = chars[begin..k].iter().collect();
        let low = word.to_ascii_lowercase();
        let own_shell = if shell_kind == "cmd" {
            low == "cmd"
        } else {
            low == "powershell" || low == "pwsh"
        };
        if own_shell {
            break;
        }
        // Valued or plain + optional :value.
        let mut r = k;
        if match_launch_valued_name(chars, begin).is_some() {
            if let Some(ve) = match_launch_value(chars, k, true) {
                r = ve;
            }
        } else if chars.get(k) == Some(&':') {
            // `(?::VALUE)?` plain-word colon value (not shell word inside).
            let mut m = k + 1;
            while m < chars.len() && !is_py_space(chars[m]) && !matches!(chars[m], ';' | '&' | '|') {
                m += 1;
            }
            let val: String = chars[k + 1..m].iter().collect();
            let vl = val.to_ascii_lowercase();
            if (shell_kind == "cmd" && vl.contains("cmd"))
                || (shell_kind != "cmd" && (vl.contains("powershell") || vl.contains("pwsh")))
            {
                break;
            }
            r = m;
        }
        let s = skip_py_spaces(chars, r);
        if s == r {
            break;
        }
        p = s;
        ends.push(p);
        if p >= chars.len() {
            break;
        }
    }
    ends
}

/// Is `low` (lowercase ASCII) an `-e`/encoded prefix?
fn is_encoded_prefix(low: &str) -> bool {
    if !low.starts_with('e') {
        return false;
    }
    let rest = &low[1..];
    if rest.is_empty() {
        return true;
    }
    if rest == "c" {
        return true;
    }
    // `e(n(c(o(d(e(d(c(o(m(m(a(n(d)?)?)?)?)?)?)?)?)?)?)?)?)?`
    let full = "encodedcommand";
    if rest.len() > full.len() - 1 {
        return false;
    }
    full[1..].starts_with(rest)
}

/// WINDOWS_DENY_LAUNCH: cmd-word and ps-word launch alternatives.
fn match_windows_deny_launch(chars: &[char]) -> bool {
    // Alt 1: cmd word + gap + switches + spaces* + COMMAND.
    let mut i = 0;
    while i < chars.len() {
        let mut hit = false;
        // `%comspec%` / `$env:comspec` / cmd(.exe), with \b-ish guards.
        let cmd_end = if chars.get(i) == Some(&'%') {
            match_ci_word(chars, i + 1, "comspec").and_then(|e| {
                (chars.get(e) == Some(&'%')).then_some(e + 1)
            })
        } else if chars.get(i) == Some(&'$') {
            let mut p = i + 1;
            let braced = chars.get(p) == Some(&'{');
            if braced {
                p += 1;
            }
            match_ci_word(chars, p, "env:comspec").and_then(|e| {
                if braced {
                    (chars.get(e) == Some(&'}')).then_some(e + 1)
                } else {
                    Some(e)
                }
            })
        } else {
            match_ci_word(chars, i, "cmd")
                .filter(|_| word_start_at(chars, i))
                .map(|mut e| {
                    if chars.get(e) == Some(&'.') {
                        if let Some(e2) = match_ci_word(chars, e + 1, "exe") {
                            e = e2;
                        }
                    }
                    e
                })
        };
        if let Some(mut p) = cmd_end {
            if matches!(chars.get(p), Some('"' | '\'')) {
                p += 1;
            }
            if let Some(g) = skip_command_gap(chars, p) {
                let mut positions = vec![g];
                for e in skip_launch_switches(chars, g, "cmd", false) {
                    positions.push(e);
                }
                for q in positions {
                    let r = skip_py_spaces(chars, q);
                    if match_win_command_at(chars, r, true, PwshArm::SimpleE) {
                        return true;
                    }
                }
            }
            hit = true;
            i = p;
        }
        if !hit {
            i += 1;
        }
    }
    // Alt 2/3: ps word + spaces+ + switches + TAIL.
    let mut i = 0;
    while i < chars.len() {
        if let Some(mut p) = match_pwsh_word_bare(chars, i) {
            if !word_start_at(chars, i) {
                i += 1;
                continue;
            }
            if matches!(chars.get(p), Some('"' | '\'')) {
                p += 1;
            }
            let s = skip_py_spaces(chars, p);
            if s == p {
                i += 1;
                continue;
            }
            let mut positions = vec![s];
            for e in skip_launch_switches(chars, s, "ps", true) {
                positions.push(e);
            }
            for q in positions {
                // TAIL: `["']?DASH ENCODED [\s:]` or `spaces* COMMAND`.
                if match_ps_tail_encoded(chars, q) {
                    return true;
                }
                let r = skip_py_spaces(chars, q);
                if match_win_command_at(chars, r, true, PwshArm::SimpleE) {
                    return true;
                }
            }
        }
        i += 1;
    }
    false
}

/// `["']?DASH ENCODED [\s:]` tail.
fn match_ps_tail_encoded(chars: &[char], pos: usize) -> bool {
    let mut p = pos;
    // Optional quote before ARGS_SEP++; if consuming the quote leaves zero ARGS_SEP chars,
    // let ARGS_SEP++ consume that quote instead (matches `['"]?[\s'",@(]++`, e.g. `powershell"-enc AAAA`).
    let q_start = if matches!(chars.get(p), Some('"' | '\'')) {
        let after_q = p + 1;
        if after_q < chars.len()
            && (is_py_space(chars[after_q])
                || matches!(chars[after_q], '\'' | '"' | ',' | '@' | '('))
        {
            after_q
        } else {
            p
        }
    } else {
        p
    };
    p = q_start;
    if !chars.get(p).is_some_and(|&c| is_ps_dash(c)) {
        return false;
    }
    p += 1;
    // ENCODED: `ec|e(n(c(o(d(e(d(c(o(m(m(a(n(d)?)?)?)?)?)?)?)?)?)?)?)?)?)` + `[\s:]`.
    // Collect the word, then check shape.
    let mut k = p;
    while k < chars.len() && is_py_word(chars[k]) {
        k += 1;
    }
    if k == p {
        return false;
    }
    let word: String = chars[p..k].iter().collect();
    if !word.is_ascii() {
        return false;
    }
    let low = word.to_ascii_lowercase();
    let ok = low == "ec" || {
        if !low.starts_with('e') {
            false
        } else {
            let rest = &low[1..];
            rest.is_empty() || "ncodedcommand".starts_with(rest)
        }
    };
    if !ok {
        return false;
    }
    matches!(chars.get(k), Some(c) if is_py_space(*c) || *c == ':')
}

/// V1 pwsh-encoded arm (no quotes around `e`, `[\s'",]` boundary, no drive
/// path, no colon): for the ANYWHERE (V1-shape) reading.
fn match_pwsh_encoded_v1(chars: &[char], pos: usize) -> bool {
    // `(?:powershell|pwsh)(?:\.exe)?['"]?[\s'",@(]++(switches)*+DASH e...`.
    let Some(mut p) = match_pwsh_word_bare(chars, pos) else {
        return false;
    };
    if !word_end_pwsh_v1(chars, pos, p) {
        // `.exe` already consumed; boundary = next char not word char.
    }
    // Optional quote before ARGS_SEP++; if consuming the quote leaves zero ARGS_SEP chars,
    // let ARGS_SEP++ consume that quote instead (matches `['"]?[\s'",@(]++`, e.g. `powershell"-enc AAAA`).
    let q_start = if matches!(chars.get(p), Some('"' | '\'')) {
        let after_q = p + 1;
        if after_q < chars.len()
            && (is_py_space(chars[after_q])
                || matches!(chars[after_q], '\'' | '"' | ',' | '@' | '('))
        {
            after_q
        } else {
            p
        }
    } else {
        p
    };
    p = q_start;
    let mut q = p;
    while q < chars.len()
        && (is_py_space(chars[q]) || matches!(chars[q], '\'' | '"' | ',' | '@' | '('))
    {
        q += 1;
    }
    if q == p {
        return false;
    }
    p = q;
    // `(?:(?![-/–—―]e(?:c|n(...))?...)...)*+`: switches that are not encoded.
    loop {
        if !chars.get(p).is_some_and(|&c| is_ps_dash(c)) {
            break;
        }
        // If an encoded switch starts here, stop.
        if match_ps_encoded_v1_at(chars, p) {
            break;
        }
        // Valued or plain word.
        let mut k = p + 1;
        let mut is_valued = false;
        if let Some(ne) = match_ps_valued_name(chars, k) {
            if match_ps_value(chars, ne).is_some() {
                // advance past value
                if let Some(ve) = match_ps_value(chars, ne) {
                    k = ve;
                    is_valued = true;
                }
            }
        }
        if !is_valued {
            let begin = k;
            while k < chars.len() && (is_py_word(chars[k]) || chars[k] == ':') {
                k += 1;
            }
            if k == begin {
                break;
            }
        }
        let s = skip_args_sep(chars, k);
        if s == k {
            break;
        }
        p = s;
    }
    match_ps_encoded_v1_at(chars, p)
}

fn word_end_pwsh_v1(_chars: &[char], _pos: usize, _end: usize) -> bool {
    true // boundary enforced by what follows (ARGS_SEP++ requires a separator)
}

/// V1 encoded switch: `[-/–—―]e(?:c|n(?:c(?:o(?:d(?:ed?\w*+)?)?)?)?)?(?=[\s'",])`.
fn match_ps_encoded_v1_at(chars: &[char], pos: usize) -> bool {
    if !chars.get(pos).is_some_and(|&c| is_ps_dash(c)) {
        return false;
    }
    let mut j = pos + 1;
    if !chars.get(j).is_some_and(|&c| fold_equiv('e', c)) {
        return false;
    }
    j += 1;
    // Optional `c|nc[od[ed?[word]*]]`.
    if chars.get(j).is_some_and(|&c| fold_equiv('c', c)) {
        j += 1;
    } else if chars.get(j).is_some_and(|&c| fold_equiv('n', c)) {
        j += 1;
        if chars.get(j).is_some_and(|&c| fold_equiv('c', c)) {
            j += 1;
            if chars.get(j).is_some_and(|&c| fold_equiv('o', c)) {
                j += 1;
                if chars.get(j).is_some_and(|&c| fold_equiv('d', c)) {
                    j += 1;
                    if chars.get(j).is_some_and(|&c| fold_equiv('e', c)) {
                        j += 1;
                        if chars.get(j).is_some_and(|&c| fold_equiv('d', c)) {
                            j += 1;
                        }
                    }
                    while j < chars.len() && is_py_word(chars[j]) {
                        j += 1;
                    }
                }
            }
        }
    }
    matches!(chars.get(j), Some(c) if is_py_space(*c) || matches!(c, '\'' | '"' | ','))
}

/// ANYWHERE reading (V1 shape minus Defender): main's start-anywhere rule.
/// Prefix: `^|sep|cmd-wrapper|\bstart(-f\w*)? + quote?`, then spaces, path,
/// COMMAND (with V1 pwsh arm). Gated by `!prose_start` by the caller.
fn match_windows_anywhere(chars: &[char]) -> bool {
    let mut starts = vec![0usize];
    for (i, &c) in chars.iter().enumerate() {
        if is_win_sep(c) {
            starts.push(i + 1);
        }
    }
    // cmd-wrapper ends (same skipper as main).
    let mut i = 0;
    while i < chars.len() {
        if let Some(end) = match_win_shell_word(chars, i) {
            let mut p = end;
            if matches!(chars.get(p), Some('"' | '\'')) {
                p += 1;
            }
            for s in skip_shell_switches(chars, p) {
                starts.push(s);
            }
            i = end;
        } else {
            i += 1;
        }
    }
    // Bare `\bstart(-f\w*)? + quote?` (V1's start-anywhere).
    let mut i = 0;
    while i < chars.len() {
        for w in ["start-process", "saps", "start"] {
            if let Some(end) = match_ci_word(chars, i, w) {
                if !word_start_at(chars, i) || !word_end_at(chars, end) {
                    continue;
                }
                // Optional `-f\w*`, then spaces, then quote?.
                let mut p = end;
                if chars.get(p) == Some(&'-')
                    && chars.get(p + 1).is_some_and(|&c| fold_equiv('f', c))
                {
                    let mut k = p + 2;
                    while k < chars.len() && is_py_word(chars[k]) {
                        k += 1;
                    }
                    p = k;
                }
                let s = skip_py_spaces(chars, p);
                if s != p {
                    let mut q = s;
                    if matches!(chars.get(q), Some('"' | '\'')) {
                        q += 1;
                    }
                    starts.push(q);
                }
                break;
            }
        }
        i += 1;
    }
    starts.sort_unstable();
    starts.dedup();
    for s in starts {
        if s > chars.len() {
            continue;
        }
        let j = skip_py_spaces(chars, s);
        // @?path? + COMMAND(V1 heads + V1 pwsh, NO defender).
        let mut positions = vec![j];
        let mut p = j;
        if chars.get(p) == Some(&'@') {
            p += 1;
            positions.push(p);
        }
        // Path to last [\/].
        let mut k = p;
        while k < chars.len()
            && !is_py_space(chars[k])
            && !matches!(chars[k], ';' | '&' | '|' | '(' | ')' | '{' | '}' | '<' | '>' | '\'' | '"' | ':')
        {
            if chars[k] == '\\' || chars[k] == '/' {
                positions.push(k + 1);
            }
            k += 1;
        }
        for q in positions {
            if match_win_simple(chars, q, false)
                || match_iex_paren(chars, q, true)
                || match_scriptblock(chars, q)
                || match_format(chars, q)
                || match_sc_reg_vssadmin(chars, q)
                || match_wmic_shadowcopy(chars, q)
                || match_pwsh_encoded_v1(chars, q)
            {
                return true;
            }
        }
    }
    // `=\s*+(iex)` tail (shared with main).
    match_eq_iex(chars)
}

/// Strip invisible marks (deny-text context set).
fn strip_deny_marks(text: &str) -> String {
    text.chars().filter(|&c| !is_deny_mark(c)).collect()
}

/// `WINDOWS_ASK_TEXT`: Defender-protection changes that ask.
fn match_windows_ask_arms(chars: &[char]) -> bool {
    // `\b(?:set|add)-mppreference\b` anywhere.
    for w in ["set", "add"] {
        let mut i = 0;
        while i < chars.len() {
            if let Some(e) = match_ci_word(chars, i, w) {
                if word_start_at(chars, i) && chars.get(e) == Some(&'-') {
                    if let Some(e2) = match_ci_word(chars, e + 1, "mppreference") {
                        if word_end_at(chars, e2) {
                            return true;
                        }
                    }
                }
            }
            i += 1;
        }
    }
    // `reg add ... windows defender`, `set/new-itemproperty ... windows defender`.
    if match_reg_add_defender(chars) || match_itemproperty_defender(chars) {
        return true;
    }
    // `\bmsft_mppreference\b`.
    if !find_words_ci(chars, &["msft_mppreference"]).is_empty() {
        return true;
    }
    // `sc stop|config|delete windefend`.
    if match_sc_windefend(chars) {
        return true;
    }
    // `(stop|set|suspend)-service ... windefend`.
    if match_service_windefend(chars) {
        return true;
    }
    // `net stop windefend`.
    if match_net_stop_windefend(chars) {
        return true;
    }
    false
}

fn match_reg_add_defender(chars: &[char]) -> bool {
    let mut i = 0;
    while i < chars.len() {
        // `\breg(\.exe)?\s++add\b`
        if let Some(e) = match_ci_word(chars, i, "reg") {
            if word_start_at(chars, i) {
                let mut p = e;
                if chars.get(p) == Some(&'.') {
                    if let Some(e2) = match_ci_word(chars, p + 1, "exe") {
                        p = e2;
                    }
                }
                let s = skip_py_spaces(chars, p);
                if s != p {
                    if let Some(e2) = match_ci_word(chars, s, "add") {
                        if word_end_at(chars, e2) && gap_has_windows_defender(chars, e2) {
                            return true;
                        }
                    }
                }
            }
        }
        i += 1;
    }
    false
}

fn match_itemproperty_defender(chars: &[char]) -> bool {
    let mut i = 0;
    while i < chars.len() {
        let mut hit = None;
        for w in ["set", "new"] {
            if let Some(e) = match_ci_word(chars, i, w) {
                if word_start_at(chars, i) && chars.get(e) == Some(&'-') {
                    if let Some(e2) = match_ci_word(chars, e + 1, "itemproperty") {
                        hit = Some(e2);
                        break;
                    }
                }
            }
        }
        if let Some(e) = hit {
            if gap_has_windows_defender(chars, e) {
                return true;
            }
        }
        i += 1;
    }
    false
}

/// `[^;&|\r\n]*windows\s*+defender` (ci).
fn gap_has_windows_defender(chars: &[char], from: usize) -> bool {
    let mut i = from;
    while i < chars.len() && !matches!(chars[i], ';' | '&' | '|' | '\r' | '\n') {
        if let Some(e) = match_ci_word(chars, i, "windows") {
            let j = skip_py_spaces(chars, e);
            if match_ci_word(chars, j, "defender").is_some() {
                return true;
            }
        }
        i += 1;
    }
    false
}

fn match_sc_windefend(chars: &[char]) -> bool {
    let mut i = 0;
    while i < chars.len() {
        if let Some(e) = match_ci_word(chars, i, "sc") {
            if word_start_at(chars, i) {
                let mut p = e;
                if chars.get(p) == Some(&'.') {
                    if let Some(e2) = match_ci_word(chars, p + 1, "exe") {
                        p = e2;
                    }
                }
                let s = skip_py_spaces(chars, p);
                if s != p {
                    for v in ["stop", "config", "delete"] {
                        if let Some(e2) = match_ci_word(chars, s, v) {
                            if word_end_at(chars, e2) {
                                let s2 = skip_py_spaces(chars, e2);
                                if s2 != e2 {
                                    if let Some(e3) = match_ci_word(chars, s2, "windefend") {
                                        if word_end_at(chars, e3) {
                                            return true;
                                        }
                                    }
                                }
                            }
                        }
                    }
                }
            }
        }
        i += 1;
    }
    false
}

fn match_service_windefend(chars: &[char]) -> bool {
    let mut i = 0;
    while i < chars.len() {
        let mut hit = None;
        for w in ["stop", "set", "suspend"] {
            if let Some(e) = match_ci_word(chars, i, w) {
                if word_start_at(chars, i) && chars.get(e) == Some(&'-') {
                    if let Some(e2) = match_ci_word(chars, e + 1, "service") {
                        // NOTE: original has NO \b after service! `\b(?:stop|set|suspend)-service\b` —
                        // wait, it DOES: `-service\b`. Check end.
                        if word_end_at(chars, e2) {
                            hit = Some(e2);
                            break;
                        }
                    }
                }
            }
        }
        if let Some(e) = hit {
            // `[^;&|\r\n]*\bwindefend\b`
            let mut k = e;
            while k < chars.len() && !matches!(chars[k], ';' | '&' | '|' | '\r' | '\n') {
                if let Some(e2) = match_ci_word(chars, k, "windefend") {
                    if word_start_at(chars, k) && word_end_at(chars, e2) {
                        return true;
                    }
                }
                k += 1;
            }
        }
        i += 1;
    }
    false
}

fn match_net_stop_windefend(chars: &[char]) -> bool {
    let mut i = 0;
    while i < chars.len() {
        if let Some(e) = match_ci_word(chars, i, "net") {
            if word_start_at(chars, i) {
                let mut p = e;
                if chars.get(p) == Some(&'.') {
                    if let Some(e2) = match_ci_word(chars, p + 1, "exe") {
                        p = e2;
                    }
                }
                let s = skip_py_spaces(chars, p);
                if s != p {
                    if let Some(e2) = match_ci_word(chars, s, "stop") {
                        if word_end_at(chars, e2) {
                            let s2 = skip_py_spaces(chars, e2);
                            if s2 != e2 {
                                if let Some(e3) = match_ci_word(chars, s2, "windefend") {
                                    if word_end_at(chars, e3) {
                                        return true;
                                    }
                                }
                            }
                        }
                    }
                }
            }
        }
        i += 1;
    }
    false
}

/// Python `windows_asks(text)`: Defender ask arms on raw + ^-dropped readings,
/// each with and without invisible marks.
pub fn windows_asks(text: &str) -> bool {
    for t in windows_search_readings(text) {
        let chars: Vec<char> = t.chars().collect();
        if match_windows_ask_arms(&chars) {
            return true;
        }
    }
    false
}

pub const DEFENDER_REASON: &str = "changes Microsoft Defender's protection";

/// Readings for `_windows_search`: raw and marks-stripped, each raw and
/// `^`-dropped (via `cmd /"c"^` fixup then caret drop).
fn windows_search_readings(text: &str) -> Vec<String> {
    let mut readings = vec![text.to_string()];
    if text.chars().any(is_deny_mark) {
        readings.push(strip_deny_marks(text));
    }
    let mut out = vec![];
    for t in readings {
        out.push(t.clone());
        if t.contains('^') {
            let unquoted = cmd_quote_caret_sub(&t);
            out.push(drop_carets(&unquoted));
        }
    }
    out
}

/// `windows_deny(text)`: main + anywhere-unless-prose + caret reading +
/// COMMAND/LAUNCH extras.
pub fn windows_deny_text(text: &str) -> bool {
    for t in windows_search_readings(text) {
        let chars: Vec<char> = t.chars().collect();
        if match_windows_deny_main(&chars) {
            return true;
        }
        if match_windows_anywhere(&chars) && !prose_start(text) {
            return true;
        }
    }
    if has_escape_or_quote(text) {
        let caret = windows_caret_reading(text);
        let unquoted = cmd_quote_caret_sub(text);
        if caret != text && caret != drop_carets(&unquoted) {
            let chars: Vec<char> = caret.chars().collect();
            if match_windows_deny_main(&chars) {
                return true;
            }
        }
    }
    for t in windows_deny_texts(text) {
        let chars: Vec<char> = t.chars().collect();
        if match_windows_deny_command(&chars) || match_windows_deny_launch(&chars) {
            return true;
        }
    }
    false
}

/// `start` inside a sentence (prose), not a command.
pub fn prose_start(text: &str) -> bool {
    let t: String = text
        .chars()
        .filter(|&c| !is_deny_mark(c))
        .map(|c| match c {
            '\u{17f}' => 's',
            '\u{212a}' => 'k',
            _ => c,
        })
        .collect();
    // Only letters/digits (any script), whitespace and `.,!?'-:\/`.
    if !t.chars().all(|c| {
        is_py_space(c) || matches!(c, '.' | ',' | '!' | '?' | '\'' | '-' | ':' | '\\' | '/') || is_py_alnum(c)
    }) {
        return false;
    }
    let low = t.to_lowercase();
    // No word `if`: split on non-alnum.
    let mut word = String::new();
    let mut words = vec![];
    for c in low.chars().chain(std::iter::once(' ')) {
        if is_py_alnum(c) {
            word.push(c);
        } else if !word.is_empty() {
            words.push(std::mem::take(&mut word));
        }
    }
    if words.iter().any(|w| w == "if") {
        return false;
    }
    // Whitespace-split words; every `start` on its own after a letter word.
    let ws_words: Vec<&str> = low.split(is_py_space).filter(|w| !w.is_empty()).collect();
    let mut found = false;
    for (k, word) in ws_words.iter().enumerate() {
        let mut rest = *word;
        let mut base = 0usize;
        while let Some(rel) = rest.find("start") {
            let i = base + rel;
            let before_ok = i == 0 || {
                let c = word[..i].chars().next_back().unwrap();
                !is_py_alnum(c)
            };
            let after_ok = {
                let after = &word[i + 5..];
                after.is_empty() || !is_py_alnum(after.chars().next().unwrap())
            };
            if before_ok && after_ok {
                found = true;
                if i > 0 || k == 0 || !prose_word_before_start(ws_words[k - 1]) {
                    return false;
                }
            }
            let advance = rel + 1;
            base += advance;
            rest = &rest[advance..];
        }
    }
    found
}

fn prose_word_before_start(word: &str) -> bool {
    let has_letter = word
        .chars()
        .any(|c| is_py_alnum(c) && !c.is_ascii_digit() && !is_decimal_digit(c));
    has_letter && !data::NOT_PROSE_BEFORE_START.contains(&word.trim_end_matches(['.', ',', '!', '?', ':', '\'']))
}

/// Non-ASCII decimal digits (Nd) for the prose `has_letter` test.
fn is_decimal_digit(c: char) -> bool {
    in_ranges(data::DIGIT_RANGES, c)
}

/// Nested-agent program spec: which CLI names count as "another agent".
#[derive(Debug, Clone)]
pub struct NestedAgentSpec {
    /// Program words, e.g. `["freefall", "freefall-client"]`.
    pub programs: &'static [&'static str],
    /// Subcommands that can act, e.g. `["run", "serve", "connect", "mcp"]`.
    pub verbs: &'static [&'static str],
    /// `python -m <program>` / `py -m` / uvx wrappers allowed (Freefall only).
    pub python_wrappers: bool,
}

/// Freefall names (fixture parity).
pub const FREEFALL_AGENT_SPEC: NestedAgentSpec = NestedAgentSpec {
    programs: &["freefall", "freefall-client"],
    verbs: &["run", "serve", "connect", "mcp"],
    python_wrappers: true,
};

/// MAOS names (runtime). A nested `sovereign dive` asks; with checks-off
/// flags it is refused.
pub const DIVE_AGENT_SPEC: NestedAgentSpec = NestedAgentSpec {
    programs: &["sovereign"],
    verbs: &["dive"],
    python_wrappers: false,
};

/// Join backslash-newline continuations (`su\` + break + `do` → `sudo`).
/// CRLF first, then backslash + any line break. Total (native).
pub fn join_continuations(text: &str) -> String {
    let t: Vec<char> = text.chars().collect();
    let mut out = String::with_capacity(text.len());
    let mut i = 0;
    while i < t.len() {
        if t[i] == '\\' {
            if t.get(i + 1) == Some(&'\r') && t.get(i + 2) == Some(&'\n') {
                i += 3;
                continue;
            }
            if t.get(i + 1).is_some_and(|&c| LINE_BREAKS.contains(&c)) {
                i += 2;
                continue;
            }
        }
        out.push(t[i]);
        i += 1;
    }
    out
}

/// Mask separators inside quoted spans (for command-end scans).
/// Single quotes pair normally; double quotes pair ONLY when closed by `\"`
/// (faithful port of a quirk in the original `_QUOTED` pattern).
fn mask_quoted(text: &str) -> String {
    let t: Vec<char> = text.chars().collect();
    let n = t.len();
    let mut out: Vec<char> = t.clone();
    let mut i = 0;
    while i < n {
        if t[i] == '\'' {
            let mut j = i + 1;
            while j < n && t[j] != '\'' && !LINE_BREAKS.contains(&t[j]) {
                j += 1;
            }
            if j < n && t[j] == '\'' {
                for ch in out.iter_mut().take(j).skip(i + 1) {
                    if matches!(*ch, ';' | '&' | '|' | '`' | ')') {
                        *ch = ' ';
                    }
                }
                i = j + 1;
                continue;
            }
        } else if t[i] == '"' {
            let mut j = i + 1;
            while j < n && t[j] != '"' && !LINE_BREAKS.contains(&t[j]) {
                if t[j] == '\\' && j + 1 < n && t[j + 1] == '"' {
                    j += 2;
                    continue;
                }
                j += 1;
            }
            if j < n && t[j] == '"' {
                for ch in out.iter_mut().take(j).skip(i + 1) {
                    if matches!(*ch, ';' | '&' | '|' | '`' | ')') {
                        *ch = ' ';
                    }
                }
                i = j + 1;
                continue;
            }
        }
        i += 1;
    }
    out.into_iter().collect()
}

/// Whether a shell starts a new command at char offset `start`.
pub fn at_command_position(text: &str, start: usize) -> bool {
    let t: Vec<char> = text.chars().collect();
    let mut j = start.min(t.len());
    // Skip any enclosing path prefix (e.g. `.venv/bin/python` or `"D:\Program Files\Freefall\freefall.exe"`).
    if j > 0 && matches!(t[j - 1], '/' | '\\') {
        // Walk back over an optional quoted path or bare path token.
        let mut k = j;
        let mut in_quote: Option<char> = None;
        while k > 0 {
            let prev = t[k - 1];
            if let Some(q) = in_quote {
                k -= 1;
                if prev == q {
                    break;
                }
            } else if LINE_BREAKS.contains(&prev) || matches!(prev, ';' | '&' | '|' | '(' | '`') {
                break;
            } else if is_py_space(prev) {
                // Only continue across spaces if a quote opens earlier on this line.
                let has_open_quote = t[..k - 1].iter().rev().take_while(|&&c| !LINE_BREAKS.contains(&c) && !matches!(c, ';' | '&' | '|')).any(|&c| c == '"' || c == '\'');
                if has_open_quote {
                    k -= 1;
                } else {
                    break;
                }
            } else if prev == '"' || prev == '\'' {
                in_quote = Some(prev);
                k -= 1;
            } else {
                k -= 1;
            }
        }
        j = k;
    }
    while j > 0 {
        let prev = t[j - 1];
        if matches!(prev, ' ' | '\t' | '\'' | '"' | '(' | '`') || is_py_space(prev) {
            j -= 1;
        } else {
            break;
        }
    }
    if j == 0 {
        return true;
    }
    let prev = t[j - 1];
    if matches!(prev, ';' | '&' | '|') || LINE_BREAKS.contains(&prev) {
        return true;
    }
    if prev == '$' && t.get(j) == Some(&'(') {
        return true;
    }
    t[j..start.min(t.len())].iter().any(|&c| LINE_BREAKS.contains(&c))
}

/// `CHECKS_OFF` shapes: `--y*|--no-c*|--confirmations off|--confirm yes`
/// at a non-space boundary (`(?<!\S)` = start or after whitespace).
fn has_checks_off(args: &str) -> bool {
    let t: Vec<char> = args.chars().collect();
    let n = t.len();
    let mut i = 0;
    while i < n {
        let at_start = i == 0 || is_py_space(t[i - 1]);
        if at_start && t[i] == '-' && t.get(i + 1) == Some(&'-') {
            let k = i + 2;
            // `--y[\w-]*`
            if t.get(k).is_some_and(|&c| fold_equiv('y', c)) {
                return true;
            }
            // `--no-c[\w-]*`
            if [k, k + 1, k + 2, k + 3].iter().all(|&p| p < n)
                && fold_equiv('n', t[k])
                && fold_equiv('o', t[k + 1])
                && t[k + 2] == '-'
                && fold_equiv('c', t[k + 3])
            {
                return true;
            }
            // `--confirmations(\s+|=)...off\b` / `--confirm(\s+|=)...yes\b`
            for (word, val) in [("confirmations", "off"), ("confirm", "yes")] {
                let mut m = k;
                let mut ok = true;
                for pc in word.chars() {
                    if !t.get(m).is_some_and(|&c| fold_equiv(pc, c)) {
                        ok = false;
                        break;
                    }
                    m += 1;
                }
                if !ok {
                    continue;
                }
                // `(\s+|=)` then optional quote then value + `\b`.
                let mut q = m;
                if t.get(q).is_some_and(|&c| is_py_space(c)) {
                    q = skip_py_spaces(&t, q);
                } else if t.get(q) == Some(&'=') {
                    q += 1;
                } else {
                    continue;
                }
                if matches!(t.get(q), Some('"' | '\'')) {
                    q += 1;
                }
                let mut r = q;
                let mut ok2 = true;
                for pc in val.chars() {
                    if !t.get(r).is_some_and(|&c| fold_equiv(pc, c)) {
                        ok2 = false;
                        break;
                    }
                    r += 1;
                }
                if ok2 && (r >= n || !is_py_word(t[r])) {
                    return true;
                }
            }
            let _ = k;
        }
        i += 1;
    }
    false
}

/// Find program invocations: `Some((match_start, verb_end))` list.
fn find_agent_invocations(text: &str, spec: &NestedAgentSpec) -> Vec<(usize, usize)> {
    let t: Vec<char> = text.chars().collect();
    let n = t.len();
    let mut out = vec![];
    let mut i = 0;
    while i < n {
        let mut p = i;
        // Optional wrappers (freefall only): `python[ver] -m`, `py -m`,
        // `uvx`, `pipx run`, `uv [tool] run`.
        if spec.python_wrappers {
            let mut q = match_python_m(&t, i);
            if q.is_none() {
                q = match_uvx(&t, i);
            }
            if let Some(qq) = q {
                p = qq;
            }
        }
        // Optional path prefix + program + optional .exe + optional quote.
        let start = i;
        // Path: scan [^breaks]* to last [\/].
        let mut k = p;
        while k < n
            && !is_py_space(t[k])
            && !matches!(t[k], ';' | '&' | '|' | '(' | ')' | '\r' | '\n' | '"' | '\'')
        {
            k += 1;
        }
        // Try program at p and after the last slash in the run.
        let mut cands = vec![p];
        let mut m = p;
        while m < k {
            if t[m] == '\\' || t[m] == '/' {
                cands.push(m + 1);
            }
            m += 1;
        }
        for c in cands {
            for prog in spec.programs {
                if let Some(mut e) = match_ci_word(&t, c, prog) {
                    // Preceded by start/separator-ish? The original pattern's
                    // start guard: `(?:\A|(?<=[\s;&|(` + quotes + breaks]))`.
                    if c > 0 {
                        let pc = t[c - 1];
                        let ok = is_py_space(pc)
                            || matches!(pc, ';' | '&' | '|' | '(' | '`' | '\'' | '"' | '\u{3}' | '\u{b}' | '\u{c}' | '\u{d}' | '\u{1c}' | '\u{1d}' | '\u{1e}' | '\u{85}' | '\u{2028}' | '\u{2029}')
                            || pc == '\\'
                            || pc == '/';
                        if !ok {
                            continue;
                        }
                    }
                    if t.get(e) == Some(&'.') {
                        if let Some(e2) = match_ci_word(&t, e + 1, "exe") {
                            e = e2;
                        }
                    }
                    if matches!(t.get(e), Some('"' | '\'')) {
                        e += 1;
                    }
                    // Require whitespace then a verb + boundary.
                    let s = skip_py_spaces(&t, e);
                    if s == e {
                        continue;
                    }
                    for v in spec.verbs {
                        if let Some(ve) = match_ci_word(&t, s, v) {
                            if word_end_at(&t, ve) {
                                out.push((start.min(c), ve));
                            }
                        }
                    }
                }
            }
        }
        i += 1;
    }
    out
}

/// `python[ver] -m` / `py -m` prefix (ci); returns pos after `-m` + spaces.
fn match_python_m(t: &[char], pos: usize) -> Option<usize> {
    let mut p = pos;
    // Optional path prefix.
    let mut k = pos;
    while k < t.len()
        && !is_py_space(t[k])
        && !matches!(t[k], ';' | '&' | '|' | '(' | ')' | '\r' | '\n' | '"' | '\'')
    {
        k += 1;
    }
    // Look for python/py token ending before ` -m`.
    let mut found = None;
    let mut m = pos;
    while m < k {
        let is_py = match_ci_word(t, m, "python")
            .map(|mut e| {
                while e < t.len() && (t[e].is_ascii_digit() || t[e] == '.') {
                    e += 1;
                }
                e
            })
            .or_else(|| match_ci_word(t, m, "py"));
        if let Some(e) = is_py {
            let s = skip_py_spaces(t, e);
            if s != e && t.get(s) == Some(&'-') && t.get(s + 1) == Some(&'m') {
                let s2 = skip_py_spaces(t, s + 2);
                if s2 != s + 2 {
                    found = Some(s2);
                }
            }
        }
        // Advance: skip path-ish.
        if t[m] == '\\' || t[m] == '/' {
            p = m + 1;
        }
        m += 1;
    }
    let _ = p;
    found
}

/// `uvx|pipx run|uv [tool] run` prefix; returns pos after + spaces.
fn match_uvx(t: &[char], pos: usize) -> Option<usize> {
    if let Some(e) = match_ci_word(t, pos, "uvx") {
        if word_end_at(t, e) {
            let s = skip_py_spaces(t, e);
            if s != e {
                return Some(s);
            }
        }
    }
    for head in ["pipx", "uv"] {
        if let Some(e) = match_ci_word(t, pos, head) {
            if !word_end_at(t, e) {
                continue;
            }
            let mut s = skip_py_spaces(t, e);
            if s == e {
                continue;
            }
            // Optional `tool`.
            if let Some(e2) = match_ci_word(t, s, "tool") {
                if word_end_at(t, e2) {
                    let s2 = skip_py_spaces(t, e2);
                    if s2 == e2 {
                        continue;
                    }
                    s = s2;
                }
            }
            if let Some(e2) = match_ci_word(t, s, "run") {
                if word_end_at(t, e2) {
                    let s2 = skip_py_spaces(t, e2);
                    if s2 != e2 {
                        return Some(s2);
                    }
                }
            }
        }
    }
    None
}

/// `starts_agent`: Deny when the text runs a nested agent with checks off
/// at a command position, Confirm when it runs one at all, else None.
pub fn starts_nested_agent(text: &str, spec: &NestedAgentSpec) -> Option<DiveAction> {
    // Raw and normalized readings, each continuation-joined (deduped).
    let joined = join_continuations(text);
    let norm_joined = join_continuations(&normalize_for_deny(text));
    let mut readings = vec![joined];
    if readings[0] != norm_joined {
        readings.push(norm_joined);
    }
    let mut found = None;
    for t in readings {
        let masked = mask_quoted(&t);
        for (start, end) in find_agent_invocations(&t, spec) {
            // Command end in the MASKED text.
            let masked_chars: Vec<char> = masked.chars().collect();
            let mut ce = end;
            while ce < masked_chars.len()
                && !matches!(masked_chars[ce], ';' | '&' | '|' | '`' | ')')
                && !LINE_BREAKS.contains(&masked_chars[ce])
            {
                ce += 1;
            }
            let args: String = t.chars().skip(end).take(ce.saturating_sub(end)).collect();
            if at_command_position(&t, start) && has_checks_off(&args) {
                return Some(DiveAction::Deny);
            }
            found = Some(DiveAction::Confirm);
        }
    }
    found
}

// ---------------------------------------------------------------------------
// Deny engine: Unix shell text (native port of `DENY_TEXT` + friends)
// ---------------------------------------------------------------------------
//
// Structure follows the original alternation arms; each arm is an explicit
// linear scanner over `&[char]`. Case-insensitive ASCII letters use
// [`fold_equiv`] (Python `re.I` semantics incl. İ/ı/ſ/K); `\b` uses
// [`is_py_word`]; `\s` uses [`is_py_space`].

/// Match ASCII pattern word `pat` at `chars[pos]` (case-insensitive via
/// [`fold_equiv`]); returns the end position.
fn match_ci_word(chars: &[char], pos: usize, pat: &str) -> Option<usize> {
    let mut p = pos;
    for pc in pat.chars() {
        let tc = *chars.get(p)?;
        let ok = if pc.is_ascii_alphabetic() {
            fold_equiv(pc.to_ascii_lowercase(), tc)
        } else {
            pc == tc
        };
        if !ok {
            return None;
        }
        p += 1;
    }
    Some(p)
}

/// Find all occurrences of any ASCII word in `words` (ci + `\b` both sides).
fn find_words_ci(chars: &[char], words: &[&str]) -> Vec<(usize, usize)> {
    let mut out = Vec::new();
    let mut i = 0;
    while i < chars.len() {
        let mut hit = None;
        for w in words {
            if let Some(end) = match_ci_word(chars, i, w) {
                if word_start_at(chars, i) && word_end_at(chars, end) {
                    hit = Some(end);
                    break;
                }
            }
        }
        if let Some(end) = hit {
            out.push((i, end));
            i = end.max(i + 1);
        } else {
            i += 1;
        }
    }
    out
}

fn skip_py_spaces(chars: &[char], mut pos: usize) -> usize {
    while pos < chars.len() && is_py_space(chars[pos]) {
        pos += 1;
    }
    pos
}

/// `rm -rf` / `rm -fr` (+ flag-letter soup containing r..f or f..r in order).
/// NOTE: no leading `\b` in the original — `farm -rf /` matches. Faithful.
fn match_rm_rf(chars: &[char]) -> bool {
    let mut i = 0;
    while i + 1 < chars.len() {
        if fold_equiv('r', chars[i]) && fold_equiv('m', chars[i + 1]) {
            let mut j = skip_py_spaces(chars, i + 2);
            if j == i + 2 || chars.get(j) != Some(&'-') {
                i += 1;
                continue;
            }
            j += 1;
            let start = j;
            while j < chars.len() && is_fold_letter(chars[j]) {
                j += 1;
            }
            let flags = &chars[start..j];
            let has = |l: char| flags.iter().any(|&c| fold_equiv(l, c));
            let pos_of = |l: char| flags.iter().position(|&c| fold_equiv(l, c));
            // `-[a-z]*r[a-z]*f` or `-[a-z]*f[a-z]*r`.
            let rf = match (pos_of('r'), pos_of('f')) {
                (Some(a), Some(b)) => a < b,
                _ => false,
            };
            let fr = match (pos_of('f'), pos_of('r')) {
                (Some(a), Some(b)) => a < b,
                _ => false,
            };
            if (has('r') || has('f')) && (rf || fr) {
                return true;
            }
        }
        i += 1;
    }
    false
}

/// `\bdd\s+if=`.
fn match_dd_if(chars: &[char]) -> bool {
    for (_, e) in find_words_ci(chars, &["dd"]) {
        let j = skip_py_spaces(chars, e);
        if j == e {
            continue;
        }
        // `if` then `=`. (No trailing boundary in the original after `if`.)
        if j + 1 < chars.len()
            && fold_equiv('i', chars[j])
            && fold_equiv('f', chars[j + 1])
            && chars.get(j + 2) == Some(&'=')
        {
            return true;
        }
    }
    false
}

/// `:(){{` fork bomb: `:`, `(`, `)`, spaces*, `{`.
fn match_fork_bomb(chars: &[char]) -> bool {
    for (i, w) in chars.windows(3).enumerate() {
        if w == [':', '(', ')'] {
            let mut j = i + 3;
            j = skip_py_spaces(chars, j);
            if chars.get(j) == Some(&'{') {
                return true;
            }
        }
    }
    false
}

/// `\bdiskutil\s+erase` / `csrutil\s+disable` (no trailing boundary: faithful).
fn match_disk_erase(chars: &[char]) -> bool {
    for (name, verb) in [("diskutil", "erase"), ("csrutil", "disable")] {
        for (s, e) in find_words_ci(chars, &[name]) {
            let _ = s;
            let j = skip_py_spaces(chars, e);
            if j == e {
                continue;
            }
            if match_ci_word(chars, j, verb).is_some() {
                return true;
            }
        }
    }
    false
}

const FETCH_WORDS: &[&str] = &["curl", "wget"];
const SHELL_WORDS: &[&str] = &[
    "sh", "bash", "zsh", "dash", "ksh", "ash", "csh", "tcsh", "mksh", "yash", "fish",
];
const PIPE_WRAPPERS: &[&str] = &[
    "env",
    "command",
    "exec",
    "nohup",
    "xargs",
    "busybox",
    "nice",
    "setsid",
    "time",
    "stdbuf",
    "timeout",
    "sudo",
    "doas",
    "caffeinate",
    "unbuffer",
    "arch",
    "ionice",
    "chrt",
    "flock",
];

/// A "real" pipe: `|` not part of `||` and not preceded by `| `, from
/// `(?<!\|)(?<!\|\s)\|(?!\|)`.
fn is_single_pipe(chars: &[char], i: usize) -> bool {
    if chars.get(i) != Some(&'|') {
        return false;
    }
    if chars.get(i.wrapping_sub(1)) == Some(&'|') {
        return false;
    }
    if i >= 2 && chars[i - 2] == '|' && is_py_space(chars[i - 1]) {
        return false;
    }
    if chars.get(i + 1) == Some(&'|') {
        return false;
    }
    true
}

/// Shell name with optional `/path/` prefix (no whitespace/separators in path).
fn match_path_shell(chars: &[char], pos: usize) -> bool {
    // Bare shell word at pos.
    for sh in SHELL_WORDS {
        if let Some(end) = match_ci_word(chars, pos, sh) {
            if word_end_at(chars, end) {
                return true;
            }
        }
    }
    // Path prefix then shell: scan a run of path chars for the last '/'.
    let mut j = pos;
    while j < chars.len() && !is_py_space(chars[j]) && !matches!(chars[j], '|' | ';' | '&' | '(' | ')' | '<' | '>' | '`') {
        j += 1;
    }
    let run = &chars[pos..j];
    if let Some(rel) = run.iter().rposition(|&c| c == '/') {
        let after = pos + rel + 1;
        for sh in SHELL_WORDS {
            if let Some(end) = match_ci_word(chars, after, sh) {
                if word_end_at(chars, end) {
                    return true;
                }
            }
        }
    }
    false
}

/// `$SHELL` forms: optional quote, `$`, optional `{`, `SHELL` + boundary.
fn match_dollar_shell(chars: &[char], pos: usize) -> bool {
    let mut p = pos;
    if matches!(chars.get(p), Some('"' | '\'')) {
        p += 1;
    }
    if chars.get(p) != Some(&'$') {
        return false;
    }
    p += 1;
    if chars.get(p) == Some(&'{') {
        p += 1;
    }
    match_ci_word(chars, p, "shell").is_some_and(|e| word_end_at(chars, e))
}

fn is_stdin_word(chars: &[char], pos: usize) -> Option<usize> {
    for w in ["-", "/dev/stdin", "/dev/fd/0", "/proc/self/fd/0"] {
        if let Some(end) = match_ci_word(chars, pos, w) {
            // `(?=\s|$|[;&|)])`
            if end >= chars.len()
                || is_py_space(chars[end])
                || matches!(chars[end], ';' | '&' | '|' | ')')
            {
                return Some(end);
            }
        }
    }
    None
}

/// `source|.` + spaces + stdin word.
fn match_source_stdin(chars: &[char], pos: usize) -> bool {
    let after = if match_ci_word(chars, pos, "source").is_some_and(|e| word_end_at(chars, e)) {
        match_ci_word(chars, pos, "source").unwrap()
    } else if chars.get(pos) == Some(&'.') {
        pos + 1
    } else {
        return false;
    };
    let j = skip_py_spaces(chars, after);
    if j == after {
        return false;
    }
    is_stdin_word(chars, j).is_some()
}

/// Quoted `/path/sh` forms: `"[^"\r\n]*/sh\b"` and `'...'` variant.
fn match_quoted_shell(chars: &[char], pos: usize) -> bool {
    let q = match chars.get(pos) {
        Some('"') => '"',
        Some('\'') => '\'',
        _ => return false,
    };
    let mut j = pos + 1;
    let mut last_slash = None;
    while j < chars.len() && chars[j] != q && chars[j] != '\r' && chars[j] != '\n' {
        if chars[j] == '/' {
            last_slash = Some(j);
        }
        j += 1;
    }
    if chars.get(j) != Some(&q) {
        return false;
    }
    let Some(slash) = last_slash else {
        return false;
    };
    for sh in SHELL_WORDS {
        if let Some(end) = match_ci_word(chars, slash + 1, sh) {
            if word_end_at(chars, end) && chars.get(end) == Some(&q) {
                return true;
            }
        }
    }
    false
}

/// Backtick/`$(` substitution containing a shell word (no ` )|;&\r\n` crossed).
fn match_subst_shell(chars: &[char], pos: usize) -> bool {
    let start = if chars.get(pos) == Some(&'`') {
        pos + 1
    } else if chars.get(pos) == Some(&'$') && chars.get(pos + 1) == Some(&'(') {
        pos + 2
    } else {
        return false;
    };
    let mut j = start;
    while j < chars.len() && !matches!(chars[j], '`' | ')' | '|' | ';' | '&' | '\r' | '\n') {
        for sh in SHELL_WORDS {
            if let Some(end) = match_ci_word(chars, j, sh) {
                if word_start_at(chars, j) && word_end_at(chars, end) {
                    return true;
                }
            }
        }
        j += 1;
    }
    false
}

fn is_glob_word_char(c: char) -> bool {
    is_py_word(c) || c == '.' || c == '-'
}

/// Glob target: `path? + [\w.-]* + (?|*|[...]) + [\w.?*\[\]-]* + boundary`.
fn match_glob_target(chars: &[char], pos: usize) -> bool {
    // Optional path prefix ending in '/'.
    let mut starts = vec![pos];
    let mut j = pos;
    while j < chars.len()
        && !is_py_space(chars[j])
        && !matches!(chars[j], '|' | ';' | '&' | '(' | ')' | '<' | '>' | '`')
    {
        if chars[j] == '/' {
            starts.push(j + 1);
        }
        j += 1;
    }
    for s in starts {
        // Word run, then a wildcard, then word run, then boundary.
        let mut k = s;
        while k < chars.len() && is_glob_word_char(chars[k]) {
            // Try wildcard at every position.
            if match_glob_wildcard(chars, k) {
                return true;
            }
            k += 1;
        }
        if match_glob_wildcard(chars, k) {
            return true;
        }
    }
    false
}

fn match_glob_wildcard(chars: &[char], k: usize) -> bool {
    let after = match chars.get(k) {
        Some('?') | Some('*') => k + 1,
        Some('[') => {
            // \[[^\]\s/]++\]
            let mut m = k + 1;
            let begin = m;
            while m < chars.len() && chars[m] != ']' && !is_py_space(chars[m]) && chars[m] != '/' {
                m += 1;
            }
            if m == begin || chars.get(m) != Some(&']') {
                return false;
            }
            m + 1
        }
        _ => return false,
    };
    let mut m = after;
    while m < chars.len()
        && (is_glob_word_char(chars[m]) || matches!(chars[m], '?' | '*' | '[' | ']'))
    {
        m += 1;
    }
    m >= chars.len() || is_py_space(chars[m]) || matches!(chars[m], ';' | '&' | '|' | ')')
}

/// Any shell-form target after a pipe (non-glob).
fn match_shell_target(chars: &[char], pos: usize) -> bool {
    match_path_shell(chars, pos)
        || match_dollar_shell(chars, pos)
        || match_source_stdin(chars, pos)
        || match_quoted_shell(chars, pos)
        || match_subst_shell(chars, pos)
}

/// Optional `/path/` prefix before a wrapper word; returns positions after the wrapper word.
fn match_wrapper_word(chars: &[char], pos: usize) -> Option<usize> {
    let mut starts = vec![pos];
    let mut k = pos;
    while k < chars.len()
        && !is_py_space(chars[k])
        && !matches!(chars[k], '|' | ';' | '&' | '(' | ')' | '<' | '>' | '`')
    {
        if chars[k] == '/' {
            starts.push(k + 1);
        }
        k += 1;
    }
    for s in starts {
        for w in PIPE_WRAPPERS {
            if let Some(end) = match_ci_word(chars, s, w) {
                if word_end_at(chars, end) {
                    return Some(end);
                }
            }
        }
    }
    None
}

/// Skip an optional `[path/]wrapper args` prefix; returns `(pos, is_glob_ok)` candidates.
fn wrapper_splits(chars: &[char], pos: usize) -> Vec<(usize, bool)> {
    // No wrapper: try directly (both shell and glob targets allowed).
    let mut out = vec![(pos, true)];
    if let Some(end) = match_wrapper_word(chars, pos) {
        // Shell target: `WRAPPER\b[^|;&()\r\n]*?\s`: every space ends a candidate split.
        let mut j = end;
        while j < chars.len() && !matches!(chars[j], '|' | ';' | '&' | '(' | ')' | '\r' | '\n') {
            if is_py_space(chars[j]) {
                out.push((j + 1, false));
            }
            j += 1;
        }
        // Glob target: only `(?:\s++(?:-[^\s]++|[0-9.]++|(?!-)[^\s/|;&()]*+/[^\s]*+))*\s++` allowed.
        let mut g = end;
        loop {
            let s = skip_py_spaces(chars, g);
            if s == g || s >= chars.len() {
                break;
            }
            out.push((s, true));
            // Try consuming one allowed glob-wrapper arg token.
            let mut m = s;
            let mut has_slash = false;
            let is_dash = chars[m] == '-';
            let is_num_only = chars[m].is_ascii_digit() || chars[m] == '.';
            let mut all_num = is_num_only;
            while m < chars.len()
                && !is_py_space(chars[m])
                && !matches!(chars[m], '|' | ';' | '&' | '(' | ')')
            {
                if chars[m] == '/' {
                    has_slash = true;
                }
                if !(chars[m].is_ascii_digit() || chars[m] == '.') {
                    all_num = false;
                }
                m += 1;
            }
            if m > s && (is_dash || all_num || has_slash) {
                g = m;
            } else {
                break;
            }
        }
    }
    out
}

fn match_fetch_pipe(chars: &[char], fetch_end: usize, interp_style: bool) -> bool {
    // Interp arm needs spaces + a non-pipe non-space char right after fetch.
    let mut i = fetch_end;
    if interp_style {
        let j = skip_py_spaces(chars, i);
        if j == i {
            return false;
        }
        match chars.get(j) {
            Some(c) if !is_py_space(*c) && *c != '|' => {}
            _ => return false,
        }
        i = j;
    }
    // Collect single pipes / `>(` on this line before another fetch word.
    let mut pipes = vec![];
    while i < chars.len() && chars[i] != '\r' && chars[i] != '\n' {
        if !FETCH_WORDS.iter().any(|w| {
            match_ci_word(chars, i, w).is_some_and(|e| word_start_at(chars, i) && word_end_at(chars, e))
        }) {
            if is_single_pipe(chars, i) {
                let mut j = i + 1;
                if chars.get(j) == Some(&'&') {
                    j += 1;
                }
                pipes.push(j);
            } else if chars[i] == '>' && chars.get(i + 1) == Some(&'(') {
                pipes.push(i + 2);
            }
        } else {
            break;
        }
        i += 1;
    }
    for p in pipes {
        // `\s*+(?:[({]\s*+)*+`
        let mut j = skip_py_spaces(chars, p);
        while let Some('(' | '{') = chars.get(j) {
            j = skip_py_spaces(chars, j + 1);
        }
        for (s, glob_ok) in wrapper_splits(chars, j) {
            if !interp_style && (match_shell_target(chars, s) || (glob_ok && match_glob_target(chars, s))) {
                return true;
            }
            if interp_style && match_interp_target(chars, s) {
                return true;
            }
        }
    }
    false
}

/// Interpreter name: `python[0-9.]*|perl[0-9.]*|ruby|node(js)?|php[0-9.]*|osascript`.
fn match_interp_word(chars: &[char], pos: usize) -> Option<usize> {
    for base in ["python", "perl", "ruby", "node", "nodejs", "php", "osascript"] {
        if let Some(mut end) = match_ci_word(chars, pos, base) {
            if matches!(base, "python" | "perl" | "php") {
                while end < chars.len() && (chars[end].is_ascii_digit() || chars[end] == '.') {
                    end += 1;
                }
            }
            // Python `\b` after `[0-9.]*` requires the last char to be `\w` (not `.`).
            if end > pos && is_py_word(chars[end - 1]) && word_end_at(chars, end) {
                return Some(end);
            }
        }
    }
    None
}

/// pwsh/powershell word (+ optional .exe) with boundary.
fn match_pwsh_word(chars: &[char], pos: usize) -> Option<usize> {
    for base in ["powershell", "pwsh"] {
        if let Some(mut end) = match_ci_word(chars, pos, base) {
            if chars.get(end) == Some(&'.')
                && match_ci_word(chars, end + 1, "exe").is_some_and(|e2| word_end_at(chars, e2))
            {
                end += 4;
            }
            if word_end_at(chars, end) {
                return Some(end);
            }
        }
    }
    None
}

/// Interp flags: `(?:\s++-(?![a-z0-9]*[cemrp])[a-z0-9]++|--(?!eval|print|command)[\w-]++)*`.
/// Returns the position after the flags.
fn skip_interp_flags(chars: &[char], mut pos: usize) -> usize {
    loop {
        let j = skip_py_spaces(chars, pos);
        if j == pos {
            return pos;
        }
        let rest = &chars[j..];
        if rest.first() == Some(&'-') && rest.get(1) == Some(&'-') {
            // Long flag: `--[\w-]+` unless eval|print|command.
            let mut k = j + 2;
            let begin = k;
            while k < chars.len() && (is_py_word(chars[k]) || chars[k] == '-') {
                k += 1;
            }
            if k == begin {
                return pos;
            }
            let name: String = chars[begin..k].iter().collect();
            let low = name.to_ascii_lowercase();
            if low.starts_with("eval") || low.starts_with("print") || low.starts_with("command") {
                return pos;
            }
            pos = k;
        } else if rest.first() == Some(&'-') {
            // Short flag: must contain no c/e/m/r/p (ASCII ci).
            let mut k = j + 1;
            let begin = k;
            while k < chars.len() && is_fold_letter(chars[k]) {
                k += 1;
            }
            if k == begin {
                return pos;
            }
            let has_bad = chars[begin..k]
                .iter()
                .any(|&c| matches!(c.to_ascii_lowercase(), 'c' | 'e' | 'm' | 'r' | 'p'));
            // Note: fold extras (İ/ſ/K) are letters but never c/e/m/r/p.
            if has_bad {
                return pos;
            }
            pos = k;
        } else {
            return pos;
        }
    }
}

/// End-of-command lookahead: `\s*+(?:[;&|)...|$)` incl. `#` comment,
/// redirection `[0-9]*+>(?!=)`, or end of text.
fn at_command_end(chars: &[char], pos: usize) -> bool {
    let j = skip_py_spaces(chars, pos);
    if j >= chars.len() {
        return true;
    }
    if matches!(chars[j], ';' | '&' | '|' | ')' | '#' | '\r' | '\n') {
        return true;
    }
    let mut k = j;
    while k < chars.len() && chars[k].is_ascii_digit() {
        k += 1;
    }
    chars.get(k) == Some(&'>') && chars.get(k + 1) != Some(&'=')
}

/// pwsh flags for the interp arm, then `-c|-command|-f|-file` + dash/stdin,
/// or end-of-command. Returns true on a full match.
fn match_pwsh_interp(chars: &[char], pos: usize) -> bool {
    let mut j = match match_pwsh_word(chars, pos) {
        Some(e) => e,
        None => return false,
    };
    // `(?:\s++-(?!EXCLUDED)\w++(?:\s++(?!-)[^\s;&|()<>]++)?)*+`
    const EXCLUDED: &[&str] = &["c", "command", "commandwithargs", "cwa", "e", "ec", "encodedcommand", "f", "file"];
    loop {
        let s = skip_py_spaces(chars, j);
        if s == j || chars.get(s) != Some(&'-') {
            break;
        }
        let mut k = s + 1;
        let begin = k;
        while k < chars.len() && (is_py_word(chars[k])) {
            k += 1;
        }
        if k == begin {
            break;
        }
        let name: String = chars[begin..k].iter().collect();
        let low = name.to_ascii_lowercase();
        if EXCLUDED.iter().any(|x| *x == low) {
            break;
        }
        j = k;
        // Optional value: spaces + non-dash-start token without separators.
        let s2 = skip_py_spaces(chars, j);
        if s2 != j && !matches!(chars.get(s2), Some('-')) {
            let mut m = s2;
            while m < chars.len() && !is_py_space(chars[m]) && !matches!(chars[m], ';' | '&' | '|' | '(' | ')' | '<' | '>') {
                m += 1;
            }
            if m > s2 {
                j = m;
            }
        }
    }
    // `(?:\s++(?:-(?:c|command|f|file)\s++)?(?:-|stdin)(?=...)|end)`.
    let s = skip_py_spaces(chars, j);
    if s != j {
        let mut k = s;
        for dash in ["command", "c", "f", "file"] {
            if chars.get(k) == Some(&'-') {
                if let Some(e) = match_ci_word(chars, k + 1, dash) {
                    if word_end_at(chars, e) {
                        let s2 = skip_py_spaces(chars, e);
                        if s2 != e {
                            k = s2;
                            break;
                        }
                    }
                }
            }
        }
        if is_stdin_word(chars, k).is_some() {
            return true;
        }
    }
    at_command_end(chars, j)
}

/// Interp target after a pipe: interpreters or pwsh with stdin/end forms.
fn match_interp_target(chars: &[char], pos: usize) -> bool {
    if match_pwsh_interp(chars, pos) {
        return true;
    }
    let Some(mut j) = match_interp_word(chars, pos) else {
        return false;
    };
    j = skip_interp_flags(chars, j);
    // Stdin form: `(?:(?:\s++--)?\s++stdin-word(?=\s|$|[;&|)]))`.
    let mut k = j;
    let s = skip_py_spaces(chars, k);
    if s != k {
        k = s;
        if chars.get(k) == Some(&'-')
            && chars.get(k + 1) == Some(&'-')
            && is_py_space(chars.get(k + 2).copied().unwrap_or('x'))
        {
            // `--` then spaces (only this exact shape; `--x` is a flag, handled above).
            let s2 = skip_py_spaces(chars, k + 2);
            if s2 != k + 2 {
                k = s2;
            }
        }
        if is_stdin_word(chars, k).is_some() {
            return true;
        }
    }
    // End form: bare interpreter reads stdin.
    at_command_end(chars, j)
}

fn match_fetch_pipeline(chars: &[char]) -> bool {
    for (_, end) in find_words_ci(chars, FETCH_WORDS) {
        if match_fetch_pipe(chars, end, false) || match_fetch_pipe(chars, end, true) {
            return true;
        }
    }
    false
}

/// Starter words for the "starter runs fetch" arm: `sh|fish|eval|source` as
/// words. (The `.` starter is handled separately with its guards.)
const STARTER_WORDS: &[&str] = &[
    "sh", "bash", "zsh", "dash", "ksh", "ash", "csh", "tcsh", "mksh", "yash", "fish", "eval",
    "source",
];

/// `.` starter: `(?:^|(?<=[\s;&|(]))\.(?=\s)`.
fn match_dot_starter(chars: &[char], pos: usize) -> Option<usize> {
    if chars.get(pos) != Some(&'.') {
        return None;
    }
    if pos > 0 {
        let p = chars[pos - 1];
        if !(is_py_space(p) || matches!(p, ';' | '&' | '|' | '(')) {
            return None;
        }
    }
    match chars.get(pos + 1) {
        Some(c) if is_py_space(*c) => Some(pos + 1),
        _ => None,
    }
}

/// Any starter at `pos`: returns its end position.
fn match_starter(chars: &[char], pos: usize) -> Option<usize> {
    for w in STARTER_WORDS {
        if let Some(end) = match_ci_word(chars, pos, w) {
            if word_start_at(chars, pos) && word_end_at(chars, end) {
                return Some(end);
            }
        }
    }
    match_dot_starter(chars, pos)
}

/// Substitution opener at `pos`: `$(`, `<(`, `=(` (not after word/`]`), backtick.
/// Returns the position inside.
fn match_subst_open(chars: &[char], pos: usize) -> Option<usize> {
    match chars.get(pos) {
        Some('`') => Some(pos + 1),
        Some('$') if chars.get(pos + 1) == Some(&'(') => Some(pos + 2),
        Some('<') if chars.get(pos + 1) == Some(&'(') => Some(pos + 2),
        Some('=') if chars.get(pos + 1) == Some(&'(') => {
            let prev_ok = pos == 0 || {
                let p = chars[pos - 1];
                !(is_py_word(p) || p == ']')
            };
            prev_ok.then_some(pos + 2)
        }
        _ => None,
    }
}

/// Fetch word inside a substitution: no `)` crossed before it.
fn subst_has_fetch(chars: &[char], mut pos: usize) -> bool {
    while pos < chars.len() && chars[pos] != ')' {
        for w in FETCH_WORDS {
            if let Some(end) = match_ci_word(chars, pos, w) {
                if word_start_at(chars, pos) && word_end_at(chars, end) {
                    return true;
                }
            }
        }
        pos += 1;
    }
    false
}

/// Skip a balanced `$(...)` span from `pos` (at `$`), for gap scanning.
/// Returns the position after the closing paren, or None.
fn skip_paren_span(chars: &[char], pos: usize) -> Option<usize> {
    if chars.get(pos) != Some(&'$') || chars.get(pos + 1) != Some(&'(') {
        return None;
    }
    let mut depth = 0usize;
    let mut i = pos + 1;
    while i < chars.len() {
        match chars[i] {
            '(' => depth += 1,
            ')' => {
                if depth == 0 {
                    return None;
                }
                depth -= 1;
                if depth == 0 {
                    return Some(i + 1);
                }
            }
            _ => {}
        }
        i += 1;
    }
    None
}

/// Skip a backtick span from `pos` (at the opening backtick).
fn skip_tick_span(chars: &[char], pos: usize) -> Option<usize> {
    if chars.get(pos) != Some(&'`') {
        return None;
    }
    let mut i = pos + 1;
    while i < chars.len() {
        if chars[i] == '\\' {
            i += 2;
            continue;
        }
        if chars[i] == '`' {
            return Some(i + 1);
        }
        i += 1;
    }
    None
}

/// Skip a `$((...))` arithmetic span from `pos` (at `$`).
fn skip_arith_span(chars: &[char], pos: usize) -> Option<usize> {
    if !(chars.get(pos) == Some(&'$') && chars.get(pos + 1) == Some(&'(') && chars.get(pos + 2) == Some(&'('))
    {
        return None;
    }
    // Find `))`: crude but matches the tempered-subspan purpose.
    let mut i = pos + 3;
    while i + 1 < chars.len() {
        if chars[i] == ')' && chars[i + 1] == ')' {
            return Some(i + 2);
        }
        i += 1;
    }
    None
}

/// "Starter runs fetch": `sh|fish|eval|source|.` then a same-line gap (no
/// nested starter, no `;&|` outside spans) with a substitution holding fetch.
fn match_starter_runs_fetch(chars: &[char]) -> bool {
    let mut i = 0;
    while i < chars.len() {
        let Some(mut j) = match_starter(chars, i) else {
            i += 1;
            continue;
        };
        // Scan the gap.
        let mut ok = false;
        while j < chars.len() && !matches!(chars[j], ';' | '&' | '|' | '\r' | '\n') {
            // Nested starter ends this attempt (a later starter gets its turn).
            if match_starter(chars, j).is_some() {
                break;
            }
            // Complete spans are skipped over (fetch inside them doesn't count
            // for THIS starter — it counts via its own OPEN attempt below).
            if let Some(after) = skip_paren_span(chars, j)
                .or_else(|| skip_tick_span(chars, j))
                .or_else(|| skip_arith_span(chars, j))
            {
                // But first: an OPEN at this spot with fetch inside still hits
                // (regex backtracking tries OPEN before consuming the span).
                if let Some(inside) = match_subst_open(chars, j) {
                    if subst_has_fetch(chars, inside) {
                        return true;
                    }
                }
                j = after;
                continue;
            }
            if let Some(inside) = match_subst_open(chars, j) {
                if subst_has_fetch(chars, inside) {
                    ok = true;
                    break;
                }
            }
            j += 1;
        }
        if ok {
            return true;
        }
        i += 1;
    }
    false
}

/// Interpreter-runs-fetch: `interp flags (<<<|<|ws) [quote] OPEN fetch`.
fn match_interp_runs_fetch(chars: &[char]) -> bool {
    let mut i = 0;
    while i < chars.len() {
        // `(?<!-)\b`: not preceded by `-`, word start.
        let guarded = i > 0 && chars[i - 1] == '-';
        let found = if !guarded {
            match_interp_word(chars, i)
                .filter(|_| word_start_at(chars, i))
                .or_else(|| match_pwsh_word(chars, i).filter(|_| word_start_at(chars, i)))
        } else {
            None
        };
        let Some(mut j) = found else {
            i += 1;
            continue;
        };
        // `(?:\s++-[\w-]++)*+`: dash flags.
        loop {
            let s = skip_py_spaces(chars, j);
            if s == j || chars.get(s) != Some(&'-') {
                break;
            }
            let mut k = s + 1;
            let begin = k;
            while k < chars.len() && (is_py_word(chars[k]) || chars[k] == '-') {
                k += 1;
            }
            if k == begin {
                break;
            }
            j = k;
        }
        // `(?:\s++-(?=\s))?`: optional lone dash.
        let s = skip_py_spaces(chars, j);
        if s != j && chars.get(s) == Some(&'-') {
            if let Some(nc) = chars.get(s + 1) {
                if is_py_space(*nc) {
                    j = s + 1;
                }
            }
        }
        // `(?:\s*+(?:<<<|<)\s*+|\s++)`: redirect or whitespace.
        let s = skip_py_spaces(chars, j);
        if chars.get(s) == Some(&'<') {
            if chars.get(s + 1) == Some(&'<') && chars.get(s + 2) == Some(&'<') {
                j = skip_py_spaces(chars, s + 3);
            } else if chars.get(s + 1) == Some(&'(') {
                j = s;
            } else {
                j = skip_py_spaces(chars, s + 1);
            }
        } else if s != j {
            j = s;
        } else {
            i += 1;
            continue;
        }
        // Optional quote, then OPEN, then fetch before `)`.
        if matches!(chars.get(j), Some('"' | '\'')) {
            j += 1;
        }
        if let Some(inside) = match_subst_open(chars, j) {
            if subst_has_fetch(chars, inside) {
                return true;
            }
        }
        i += 1;
    }
    false
}

/// `DENY_TEXT` on normalized text: dangerous shell text. Native port of the
/// alternation arms (order irrelevant — existence semantics).
pub fn deny_text(text: &str) -> bool {
    let chars: Vec<char> = text.chars().collect();
    match_rm_rf(&chars)
        || !find_words_ci(&chars, &["sudo", "mkfs"]).is_empty()
        || match_dd_if(&chars)
        || match_fork_bomb(&chars)
        || match_disk_erase(&chars)
        || match_fetch_pipeline(&chars)
        || match_starter_runs_fetch(&chars)
        || match_interp_runs_fetch(&chars)
}

// ---------------------------------------------------------------------------
// Normalizers (ported from freefall deny.rs: ANSI-C decoding, bash quoting)
// ---------------------------------------------------------------------------
//
// These undo shell obfuscation for the deny check only; the typed text the
// user sees is unchanged. All functions are total and linear-time.

/// `ansi_c_keep`: fullmatch `[\w./-]` (Python `\w`).
fn ansi_c_keep_char(c: char) -> bool {
    is_py_word(c) || c == '.' || c == '/' || c == '-'
}

enum Escape {
    Code(u32),
    Text(String),
}

/// The escape at `body[i]` (a backslash) in the body of a `$'...'`, as its
/// code point or the text bash keeps as written, and where it ends.
fn ansi_c_escape(body: &[char], i: usize) -> (Escape, usize) {
    let Some(&c) = body.get(i + 1) else {
        return (Escape::Text("\\".into()), i + 1);
    };
    let digits = |from: usize, radix: u32, most: usize| {
        let mut j = from;
        while j < body.len() && j - from < most && body[j].is_digit(radix) {
            j += 1;
        }
        j
    };
    let simple = match c {
        'a' => Some(7),
        'b' => Some(8),
        'e' | 'E' => Some(27),
        'f' => Some(12),
        'n' => Some(10),
        'r' => Some(13),
        't' => Some(9),
        'v' => Some(11),
        '\\' => Some(92),
        '\'' => Some(39),
        '"' => Some(34),
        '?' => Some(63),
        _ => None,
    };
    if let Some(code) = simple {
        return (Escape::Code(code), i + 2);
    }
    if let Some(most) = match c {
        'x' => Some(2),
        'u' => Some(4),
        'U' => Some(8),
        _ => None,
    } {
        let j = digits(i + 2, 16, most);
        if j == i + 2 {
            return (Escape::Text(format!("\\{c}")), i + 2);
        }
        let hex: String = body[i + 2..j].iter().collect();
        return (Escape::Code(u32::from_str_radix(&hex, 16).unwrap_or(u32::MAX)), j);
    }
    if c.is_digit(8) {
        let j = digits(i + 1, 8, 3);
        let oct: String = body[i + 1..j].iter().collect();
        return (Escape::Code(u32::from_str_radix(&oct, 8).unwrap_or(0) & 0xFF), j);
    }
    if c == 'c' {
        if let Some(&x) = body.get(i + 2) {
            // C toupper on the byte: the first UTF-8 byte of a non-ASCII X.
            let byte = if x.is_ascii() {
                x.to_ascii_uppercase() as u32
            } else {
                x.to_string().as_bytes()[0] as u32
            };
            let mut j = i + 3;
            if x == '\\' && body.get(j) == Some(&'\\') {
                j += 1;
            }
            return (Escape::Code(byte & 0x1F), j);
        }
    }
    (Escape::Text(format!("\\{c}")), i + 2)
}

/// A decoded escape is kept only when it is a word character, ".", "/" or
/// "-"; code 0 is NUL, and bash drops a `\U` escape at 0x80000000 or above.
fn ansi_c_char(code: u32) -> String {
    if code == 0 {
        return "\0".into();
    }
    if code >= 0x8000_0000 {
        return String::new();
    }
    match char::from_u32(code).map(String::from) {
        Some(ch) if ch.chars().all(ansi_c_keep_char) && ch.chars().count() == 1 => ch,
        _ => "_".into(),
    }
}

/// Escapes decoded and, with `cut`, nothing from a NUL on; without `cut` a
/// NUL reads as "_".
fn ansi_c_body(body: &[char], cut: bool) -> String {
    let mut out = String::new();
    let mut i = 0;
    while i < body.len() {
        let piece = if body[i] == '\\' {
            let (value, next) = ansi_c_escape(body, i);
            i = next;
            match value {
                Escape::Code(code) => ansi_c_char(code),
                Escape::Text(text) => text,
            }
        } else {
            i += 1;
            body[i - 1].to_string()
        };
        if piece == "\0" {
            if cut {
                break;
            }
            out.push('_');
        } else {
            out.push_str(&piece);
        }
    }
    out
}

/// A `#` after one of these begins a comment (bash's blanks, newline and
/// metacharacters; other whitespace is part of a word).
fn word_start(c: char) -> bool {
    matches!(c, ' ' | '\t' | '\n' | ';' | '&' | '|' | '(' | ')' | '<' | '>')
}

/// The here-document after `<<` at `t[i]`: its delimiter, whether any part
/// of it is quoted, whether `<<-` strips leading tabs, and where it ends.
fn heredoc_word(t: &[char], i: usize, limit: usize) -> (Vec<char>, bool, bool, usize) {
    let strip = i < limit && t[i] == '-';
    let mut i = i + usize::from(strip);
    while i < limit && (t[i] == ' ' || t[i] == '\t') {
        i += 1;
    }
    let mut j = i;
    while j < limit && !is_py_space(t[j]) && !matches!(t[j], ';' | '&' | '|' | '(' | ')' | '<' | '>') {
        j += 1;
    }
    let word = &t[i..j];
    let quoted = word.iter().any(|&c| matches!(c, '\'' | '"' | '\\'));
    let delim = word
        .iter()
        .copied()
        .filter(|&c| !matches!(c, '\'' | '"' | '\\'))
        .collect();
    (delim, quoted, strip, j)
}

type LineIndex = [std::collections::HashMap<Vec<char>, Vec<(usize, usize)>>; 2];

fn line_index(t: &[char]) -> LineIndex {
    let mut index: LineIndex = [std::collections::HashMap::new(), std::collections::HashMap::new()];
    let mut i = 0;
    loop {
        let end = t[i..].iter().position(|&c| c == '\n').map_or(t.len(), |k| i + k);
        let line = &t[i..end];
        let tabs = line.iter().take_while(|&&c| c == '\t').count();
        index[0].entry(line.to_vec()).or_default().push((i, end));
        index[1].entry(line[tabs..].to_vec()).or_default().push((i, end));
        if end == t.len() {
            break;
        }
        i = end + 1;
    }
    index
}

fn heredoc_end(index: &LineIndex, i: usize, limit: usize, delim: &[char], strip: bool) -> (usize, usize) {
    let found = index[usize::from(strip)].get(delim).map_or(&[][..], Vec::as_slice);
    let k = found.partition_point(|&(start, _)| start < i);
    match found.get(k) {
        Some(&(start, end)) if end <= limit => (start, end),
        _ => (limit, limit),
    }
}

/// The closing backtick of the substitution opened at `t[i]`.
fn closing_backtick(t: &[char], i: usize, limit: usize) -> usize {
    let mut j = i + 1;
    while j < limit && t[j] != '`' {
        j += if t[j] == '\\' { 2 } else { 1 };
    }
    j.min(limit)
}

#[derive(Clone, Copy, PartialEq)]
enum CtxKind {
    Cmd,
    Ar,
    Dq,
    Par,
    Hd,
}

struct Ctx {
    kind: CtxKind,
    closer: char,
    depth: usize,
    limit: usize,
    after: usize,
    cases: usize,
    cmd_pos: bool,
    esac_pos: bool,
    fname: bool,
}

fn ctx(kind: CtxKind, closer: char, limit: usize, after: usize) -> Ctx {
    Ctx {
        kind,
        closer,
        depth: 0,
        limit,
        after,
        cases: 0,
        cmd_pos: kind == CtxKind::Cmd,
        esac_pos: kind == CtxKind::Cmd,
        fname: false,
    }
}

/// The word at `t[i]` if at most 8 chars ending at a blank/metacharacter/limit.
fn bare_word(t: &[char], i: usize, limit: usize) -> String {
    let end = limit.min(i + 9);
    let mut j = i;
    while j < end && !word_start(t[j]) {
        j += 1;
    }
    if j < end || j == limit {
        t[i..j].iter().collect()
    } else {
        String::new()
    }
}

/// The index of the `)` closing each `(`, as bash pairs them.
fn paren_pairs(t: &[char]) -> Vec<usize> {
    let n = t.len();
    let mut pairs = vec![usize::MAX; n];
    let mut opened: Vec<(usize, bool)> = Vec::new();
    let mut in_dq = vec![false];
    let mut k = 0;
    while k < n {
        let ch = t[k];
        if ch == '\\' {
            k += 2;
            continue;
        }
        if *in_dq.last().unwrap_or(&false) {
            if ch == '"' {
                in_dq.pop();
            } else if ch == '$' && t.get(k + 1) == Some(&'(') {
                opened.push((k + 1, true));
                in_dq.push(false);
                k += 2;
                continue;
            }
        } else if ch == '\'' {
            let escapes = k > 0 && t[k - 1] == '$';
            k += 1;
            while k < n && t[k] != '\'' {
                k += if escapes && t[k] == '\\' { 2 } else { 1 };
            }
        } else if ch == '"' {
            in_dq.push(true);
        } else if ch == '(' {
            opened.push((k, false));
        } else if ch == ')' {
            if let Some((o, left_dq)) = opened.pop() {
                pairs[o] = k;
                if left_dq {
                    in_dq.pop();
                }
            }
        }
        k += 1;
    }
    pairs
}

/// Whether the `((` at `t[i]` is arithmetic.
fn arithmetic(pairs: &[usize], i: usize, limit: usize) -> bool {
    let inner = pairs.get(i + 1).copied().unwrap_or(usize::MAX);
    inner != usize::MAX && pairs.get(i).copied() == Some(inner + 1) && inner + 1 < limit
}

fn starts_with_chars(t: &[char], i: usize, s: &str) -> bool {
    let v: Vec<char> = s.chars().collect();
    t.get(i..i + v.len()).is_some_and(|w| w == v.as_slice())
}

/// `$'...'` decoded only where bash decodes it, with a stack of contexts.
/// With `legacy`, `case`/`esac` count wherever a word starts and `$((`/`((`
/// are always arithmetic.
fn bash_reading(t: &[char], cut: bool, legacy: bool) -> String {
    let n = t.len();
    let mut out = String::with_capacity(n);
    let mut stack = vec![ctx(CtxKind::Cmd, ' ', n, n)];
    let mut pending: std::collections::VecDeque<(Vec<char>, bool, bool)> = Default::default();
    let mut lines: Option<LineIndex> = None;
    let mut pairs: Option<Vec<usize>> = None;
    let mut i = 0;
    loop {
        while stack.len() > 1 && i >= stack.last().unwrap().limit {
            let done = stack.pop().unwrap();
            if i < done.after {
                out.extend(&t[i..done.after]);
                i = done.after;
            }
        }
        if i >= n {
            break;
        }
        let top = stack.len() - 1;
        let (kind, closer, limit) = (stack[top].kind, stack[top].closer, stack[top].limit);
        let c = t[i];
        let (at_cmd, at_esac) = (stack[top].cmd_pos, stack[top].esac_pos);
        if kind == CtxKind::Cmd && c != ' ' && c != '\t' {
            let sep = matches!(c, ';' | '&' | '|' | '(' | ')' | '\n');
            let item_end = stack[top].cases > 0 && matches!(c, ';' | '&') && i > 0 && t[i - 1] == ';';
            stack[top].cmd_pos = sep && !item_end;
            stack[top].esac_pos = sep;
        }
        if c == '\\' {
            let j = (i + 2).min(limit);
            out.extend(&t[i..j]);
            i = j;
            continue;
        }
        if c == '`' {
            let close = closing_backtick(t, i, limit);
            stack.push(ctx(CtxKind::Cmd, '`', close, (close + 1).min(limit)));
            out.push(c);
            i += 1;
            continue;
        }
        if c == '$' && i + 1 < limit {
            let next = t[i + 1];
            if next == '$' {
                out.push_str("$$");
                i += 2;
                continue;
            }
            if next == '('
                && starts_with_chars(t, i, "$((")
                && (legacy || arithmetic(pairs.get_or_insert_with(|| paren_pairs(t)), i + 1, limit))
            {
                stack.push(ctx(CtxKind::Ar, ' ', limit, limit));
                out.push_str("$((");
                i += 3;
                continue;
            }
            if next == '(' {
                stack.push(ctx(CtxKind::Cmd, ')', limit, limit));
                out.push_str("$(");
                i += 2;
                continue;
            }
            if next == '{' {
                stack.push(ctx(CtxKind::Par, ' ', limit, limit));
                out.push_str("${");
                i += 2;
                continue;
            }
            if next == '\'' && matches!(kind, CtxKind::Cmd | CtxKind::Ar | CtxKind::Par) {
                let mut j = i + 2;
                while j < limit && t[j] != '\'' {
                    j += if t[j] == '\\' { 2 } else { 1 };
                }
                if j >= limit {
                    out.extend(&t[i..limit]);
                    i = limit;
                    continue;
                }
                out.push_str(&ansi_c_body(&t[i + 2..j], cut));
                i = j + 1;
                continue;
            }
            if next == '"' && matches!(kind, CtxKind::Cmd | CtxKind::Par) {
                i += 1; // the $ of $"..." goes
                continue;
            }
        }
        // `single_quote` inlined (Rust closures borrow `out`; loop instead).
        match kind {
            CtxKind::Dq => {
                if c == '"' {
                    stack.pop();
                }
            }
            CtxKind::Par => {
                if c == '}' {
                    stack.pop();
                } else if c == '"' {
                    stack.push(ctx(CtxKind::Dq, ' ', limit, limit));
                } else if c == '\'' {
                    let j = t[i + 1..limit]
                        .iter()
                        .position(|&x| x == '\'')
                        .map_or(limit, |k| i + 1 + k + 1);
                    out.extend(&t[i..j]);
                    i = j;
                    continue;
                }
            }
            CtxKind::Ar => {
                if c == '(' {
                    stack[top].depth += 1;
                } else if c == ')' && stack[top].depth > 0 {
                    stack[top].depth -= 1;
                } else if c == ')' {
                    stack.pop();
                    let end = if starts_with_chars(t, i, "))") { i + 2 } else { i + 1 };
                    out.extend(&t[i..end]);
                    i = end;
                    continue;
                }
            }
            CtxKind::Cmd => {
                if c == '\'' {
                    let j = t[i + 1..limit]
                        .iter()
                        .position(|&x| x == '\'')
                        .map_or(limit, |k| i + 1 + k + 1);
                    out.extend(&t[i..j]);
                    i = j;
                    continue;
                }
                let word = i == 0 || word_start(t[i - 1]);
                if word && !legacy && !word_start(c) {
                    if stack[top].fname {
                        let mut j = i;
                        while j < limit && !word_start(t[j]) {
                            j += 1;
                        }
                        out.extend(&t[i..j]);
                        i = j;
                        (stack[top].cmd_pos, stack[top].esac_pos, stack[top].fname) = (true, true, false);
                        continue;
                    }
                    let w = bare_word(t, i, limit);
                    let cases = stack[top].cases;
                    let reserved = if at_cmd && data::LEAD_WORDS.contains(&w.as_str()) {
                        Some((true, true, false))
                    } else if at_cmd && w == "function" {
                        Some((false, false, true))
                    } else if (at_cmd && data::END_WORDS.contains(&w.as_str()))
                        || w == "]]"
                        || (w == "in" && cases > 0 && !at_cmd)
                    {
                        Some((false, true, false))
                    } else if at_esac && w == "esac" {
                        stack[top].cases = cases.saturating_sub(1);
                        Some((false, true, false))
                    } else {
                        None
                    };
                    if let Some(r) = reserved {
                        out.push_str(&w);
                        i += w.chars().count();
                        (stack[top].cmd_pos, stack[top].esac_pos, stack[top].fname) = r;
                        continue;
                    }
                }
                let after4 = t.get(i + 4).copied();
                let dparen = word && starts_with_chars(t, i, "((");
                if c == '"' {
                    stack.push(ctx(CtxKind::Dq, ' ', limit, limit));
                } else if dparen && (legacy || arithmetic(pairs.get_or_insert_with(|| paren_pairs(t)), i, limit)) {
                    stack.push(ctx(CtxKind::Ar, ' ', limit, limit));
                    out.push_str("((");
                    i += 2;
                    continue;
                } else if c == '(' && closer == ')' {
                    stack[top].depth += 1;
                } else if c == ')' && closer == ')' && stack[top].depth > 0 {
                    stack[top].depth -= 1;
                } else if c == ')' && closer == ')' && stack[top].cases == 0 {
                    stack.pop();
                } else if (if legacy { word } else { at_cmd }) && starts_with_chars(t, i, "case") && after4.is_some_and(is_py_space) {
                    stack[top].cases += 1;
                } else if legacy
                    && word
                    && starts_with_chars(t, i, "esac")
                    && matches!(after4, None | Some(' ' | '\t' | '\n' | ';' | '&' | '|' | ')'))
                {
                    stack[top].cases = stack[top].cases.saturating_sub(1);
                } else if c == '#' && word {
                    let mut j = i;
                    while j < limit && !LINE_BREAKS.contains(&t[j]) {
                        j += 1;
                    }
                    out.extend(&t[i..j]);
                    i = j;
                    continue;
                } else if c == '<' && starts_with_chars(t, i, "<<") && !starts_with_chars(t, i, "<<<") {
                    let (delim, quoted, strip, j) = heredoc_word(t, i + 2, limit);
                    if !delim.is_empty() {
                        pending.push_back((delim, quoted, strip));
                    }
                    out.extend(&t[i..j]);
                    i = j;
                    continue;
                } else if c == '\n' && !pending.is_empty() {
                    out.push(c);
                    i += 1;
                    let (delim, quoted, strip) = pending.pop_front().unwrap();
                    let index = lines.get_or_insert_with(|| line_index(t));
                    let (body_end, line_end) = heredoc_end(index, i, limit, &delim, strip);
                    if quoted {
                        out.extend(&t[i..line_end]);
                        i = line_end;
                    } else {
                        stack.push(ctx(CtxKind::Hd, ' ', body_end, line_end));
                    }
                    continue;
                }
            }
            CtxKind::Hd => {}
        }
        out.push(c);
        i += 1;
    }
    out
}

/// Main's `$'...'` reading before #340 (`\xHH` and octal escapes in a body
/// of word characters, `.`, `/` and `-`, cut at a NUL).
pub fn ansi_c_strings_v1(text: &str) -> String {
    let t: Vec<char> = text.chars().collect();
    let n = t.len();
    let mut out = String::new();
    let mut i = 0;
    while i < n {
        // `\$'((?:[\w./\-]|\\x[0-9a-fA-F]{1,2}|\\[0-7]{1,3})*)'`
        if t[i] == '$' && t.get(i + 1) == Some(&'\'') {
            let mut j = i + 2;
            let mut ok = true;
            let mut body = String::new();
            while j < n && t[j] != '\'' {
                if is_py_word(t[j]) || matches!(t[j], '.' | '/' | '-') {
                    body.push(t[j]);
                    j += 1;
                } else if t[j] == '\\' {
                    // `\xHH` (1-2 hex) or octal (1-3 digits); else the body ends.
                    let mut k = j + 1;
                    if t.get(k) == Some(&'x') {
                        k += 1;
                        let begin = k;
                        while k < n && k - begin < 2 && t[k].is_ascii_hexdigit() {
                            k += 1;
                        }
                        if k == begin {
                            ok = false;
                            break;
                        }
                        let v = u32::from_str_radix(&t[begin..k].iter().collect::<String>(), 16).unwrap();
                        body.push(char::from_u32(v).unwrap_or('_'));
                    } else if t.get(k).is_some_and(|c| c.is_digit(8)) {
                        let begin = k;
                        while k < n && k - begin < 3 && t[k].is_digit(8) {
                            k += 1;
                        }
                        let v = u32::from_str_radix(&t[begin..k].iter().collect::<String>(), 8).unwrap();
                        body.push(char::from_u32(v).unwrap_or('_'));
                    } else {
                        ok = false;
                        break;
                    }
                    j = k;
                } else {
                    ok = false;
                    break;
                }
            }
            if ok && t.get(j) == Some(&'\'') {
                // Keep decoded chars that are word chars (NUL kept, cut below).
                let mut decoded = String::new();
                for c in body.chars() {
                    if c == '\0' || ansi_c_keep_char(c) {
                        decoded.push(c);
                    } else {
                        decoded.push('_');
                    }
                }
                // Cut at NUL.
                if let Some(k) = decoded.find('\0') {
                    decoded.truncate(k);
                }
                out.push_str(&decoded);
                i = j + 1;
                continue;
            }
        }
        out.push(t[i]);
        i += 1;
    }
    out
}

/// Whether a `$'...'` anywhere in the text has an escape decoding to an
/// ASCII letter or digit.
pub fn ansi_c_spells_command(text: &str) -> bool {
    let t: Vec<char> = text.chars().collect();
    let n = t.len();
    let find = |from: usize| (from..n.saturating_sub(1)).find(|&k| t[k] == '$' && t[k + 1] == '\'');
    let mut at = find(0);
    while let Some(i) = at {
        let mut j = i + 2;
        while j < n && t[j] != '\'' {
            if t[j] != '\\' {
                j += 1;
                continue;
            }
            if matches!(t.get(j + 1), Some('x' | 'u' | 'U' | '0'..='7')) {
                let (value, next) = ansi_c_escape(&t, j);
                if let Escape::Code(code) = value {
                    if code < 0x80 && char::from_u32(code).is_some_and(|c| c.is_ascii_alphanumeric()) {
                        return true;
                    }
                }
                j = next;
            } else {
                j += 2;
            }
        }
        at = find(j.saturating_sub(1).max(i + 2));
    }
    false
}

/// Every `$'...'` replaced with what bash puts in the word, `$"..."` read
/// like `"..."`. With `quotes`, only where bash decodes one; without, every
/// `$'` starts one. With `cut`, a NUL drops the rest of its string.
pub fn ansi_c_reading(text: &str, quotes: bool, cut: bool, legacy: bool) -> String {
    let t: Vec<char> = text.chars().collect();
    if quotes {
        return bash_reading(&t, cut, legacy);
    }
    let n = t.len();
    let mut out = String::with_capacity(text.len());
    let mut i = 0;
    while i < n {
        let c = t[i];
        let next = if c == '$' { t.get(i + 1).copied() } else { None };
        if next == Some('"') {
            i += 1; // the $ of $"..." goes
            continue;
        }
        if next != Some('\'') {
            out.push(c);
            i += 1;
            continue;
        }
        let mut j = i + 2;
        while j < n && t[j] != '\'' {
            j += if t[j] == '\\' { 2 } else { 1 };
        }
        if j >= n {
            out.extend(&t[i..]);
            break;
        }
        out.push_str(&ansi_c_body(&t[i + 2..j], cut));
        i = j + 1;
    }
    out
}

pub const ESCAPED_REASON: &str = "types text spelled in escape codes";

/// Readings separator: a line break ends each command and the `;` keeps
/// `\s` in a rule from spanning two readings.
pub const READINGS_SEP: &str = "\n;\n";

/// `${IFS}` / `$IFS` -> space.
fn ifs_sub(text: &str) -> String {
    // `${IFS}` first (it contains `$IF`... no: check `${IFS}` literally, else `$IFS`).
    let mut out = String::with_capacity(text.len());
    let t: Vec<char> = text.chars().collect();
    let mut i = 0;
    while i < t.len() {
        if t[i] == '$'
            && t.get(i + 1) == Some(&'{')
            && t.get(i + 2..i + 5) == Some(&['I', 'F', 'S'])
            && t.get(i + 5) == Some(&'}')
        {
            out.push(' ');
            i += 6;
        } else if t[i] == '$' && t.get(i + 1..i + 4) == Some(&['I', 'F', 'S']) {
            out.push(' ');
            i += 4;
        } else {
            out.push(t[i]);
            i += 1;
        }
    }
    out
}

/// Backslash before a line break continues the command: `\\\r?\n` -> space.
fn continuation_sub(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let t: Vec<char> = text.chars().collect();
    let mut i = 0;
    while i < t.len() {
        if t[i] == '\\' {
            if t.get(i + 1) == Some(&'\r') && t.get(i + 2) == Some(&'\n') {
                out.push(' ');
                i += 3;
                continue;
            }
            if t.get(i + 1) == Some(&'\n') {
                out.push(' ');
                i += 2;
                continue;
            }
        }
        out.push(t[i]);
        i += 1;
    }
    out
}

/// Quotes inside or around a bare word vanish: `'...'` / `"..."` with
/// `[\w./-]*` inside become the inside.
fn quoted_sub(text: &str) -> String {
    fn inner_ok(c: char) -> bool {
        is_py_word(c) || c == '.' || c == '/' || c == '-'
    }
    let t: Vec<char> = text.chars().collect();
    let n = t.len();
    let mut out = String::new();
    let mut i = 0;
    while i < n {
        let c = t[i];
        if c == '\'' || c == '"' {
            let mut j = i + 1;
            while j < n && inner_ok(t[j]) {
                j += 1;
            }
            if j < n && t[j] == c {
                out.extend(&t[i + 1..j]);
                i = j + 1;
                continue;
            }
        }
        out.push(c);
        i += 1;
    }
    out
}

/// The shell drops a backslash before a letter, digit, `-`, `.` or `/`.
fn escape_sub(text: &str) -> String {
    fn kept(c: char) -> bool {
        c.is_ascii_alphanumeric() || matches!(c, '.' | '/' | '-')
    }
    let t: Vec<char> = text.chars().collect();
    let mut out = String::with_capacity(text.len());
    let mut i = 0;
    while i < t.len() {
        if t[i] == '\\' && t.get(i + 1).is_some_and(|&c| kept(c)) {
            i += 1;
            out.push(t[i]);
            i += 1;
        } else {
            out.push(t[i]);
            i += 1;
        }
    }
    out
}

/// `(/[cCkK]\s*+")\^`: cmd strips the quotes, then reads `^` as an escape.
fn cmd_quote_caret_sub(text: &str) -> String {
    // Find `/[cCkK]` + spaces + `"` + `^`; drop the `^`.
    let t: Vec<char> = text.chars().collect();
    let mut out = String::with_capacity(text.len());
    let mut i = 0;
    while i < t.len() {
        if t[i] == '/'
            && t.get(i + 1).is_some_and(|c| matches!(c, 'c' | 'C' | 'k' | 'K'))
        {
            let mut j = i + 2;
            while j < t.len() && is_py_space(t[j]) {
                j += 1;
            }
            if t.get(j) == Some(&'"') && t.get(j + 1) == Some(&'^') {
                out.extend(&t[i..=j]);
                i = j + 2;
                continue;
            }
        }
        out.push(t[i]);
        i += 1;
    }
    out
}

/// `\^\r?\n` (cmd joins) is dropped; backtick-newline becomes a space.
fn caret_line_sub(text: &str) -> String {
    sub_line_cont(text, '^', "")
}

fn backtick_line_sub(text: &str) -> String {
    sub_line_cont(text, '`', " ")
}

fn escape_line_sub(text: &str) -> String {
    let t: Vec<char> = text.chars().collect();
    let mut out = String::with_capacity(text.len());
    let mut i = 0;
    while i < t.len() {
        if (t[i] == '^' || t[i] == '`')
            && (t.get(i + 1) == Some(&'\n')
                || (t.get(i + 1) == Some(&'\r') && t.get(i + 2) == Some(&'\n')))
        {
            out.push(' ');
            i += if t.get(i + 1) == Some(&'\r') { 3 } else { 2 };
        } else {
            out.push(t[i]);
            i += 1;
        }
    }
    out
}

fn sub_line_cont(text: &str, lead: char, rep: &str) -> String {
    let t: Vec<char> = text.chars().collect();
    let mut out = String::with_capacity(text.len());
    let mut i = 0;
    while i < t.len() {
        if t[i] == lead {
            if t.get(i + 1) == Some(&'\n') {
                out.push_str(rep);
                i += 2;
                continue;
            }
            if t.get(i + 1) == Some(&'\r') && t.get(i + 2) == Some(&'\n') {
                out.push_str(rep);
                i += 3;
                continue;
            }
        }
        out.push(t[i]);
        i += 1;
    }
    out
}

/// Drop every `^` except after a quote or slash (regex anchor). The
/// look-behind reads the original text.
fn drop_carets(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut prev = None;
    for c in text.chars() {
        if c != '^' || matches!(prev, Some('"' | '\'' | '/')) {
            out.push(c);
        }
        prev = Some(c);
    }
    out
}

/// Drop a cmd caret or PowerShell backtick before a letter, digit, `_`,
/// `.` or `-` (but not a caret right after a quote or slash).
fn drop_escapes(text: &str) -> String {
    let chars: Vec<char> = text.chars().collect();
    let mut out = String::with_capacity(text.len());
    for (i, &c) in chars.iter().enumerate() {
        let next = chars
            .get(i + 1)
            .is_some_and(|n| n.is_ascii_alphanumeric() || matches!(n, '_' | '.' | '-'));
        let prev = i.checked_sub(1).map(|j| chars[j]);
        let drop = next && (c == '`' || (c == '^' && !matches!(prev, Some('"' | '\'' | '/'))));
        if !drop {
            out.push(c);
        }
    }
    out
}

/// `& ('Remove'+'-Item')` becomes `& Remove-Item`: `[&.]`, `(`, quoted
/// `[\w./-]` pieces joined by `+`, `)`.
fn join_built_calls(text: &str) -> String {
    fn piece_ok(c: char) -> bool {
        is_py_word(c) || c == '.' || c == '/' || c == '-'
    }
    let t: Vec<char> = text.chars().collect();
    let n = t.len();
    let mut out = String::new();
    let mut i = 0;
    while i < n {
        let mut j = i;
        if !(t[j] == '&' || t[j] == '.') {
            out.push(t[i]);
            i += 1;
            continue;
        }
        j += 1;
        j = skip_while(t.get(j..), is_py_space, j);
        if t.get(j) != Some(&'(') {
            out.push(t[i]);
            i += 1;
            continue;
        }
        j += 1;
        j = skip_while(t.get(j..), is_py_space, j);
        // One or more quoted pieces joined by `+`.
        let mut name = String::new();
        let mut count = 0usize;
        loop {
            let q = t.get(j).copied();
            if q != Some('\'') && q != Some('"') {
                break;
            }
            let q = q.unwrap();
            let mut k = j + 1;
            while k < n && piece_ok(t[k]) {
                k += 1;
            }
            if t.get(k) != Some(&q) {
                break;
            }
            name.extend(&t[j + 1..k]);
            count += 1;
            j = skip_while(t.get(k + 1..), is_py_space, k + 1);
            if t.get(j) == Some(&'+') {
                j = skip_while(t.get(j + 1..), is_py_space, j + 1);
                continue;
            }
            break;
        }
        if count == 0 {
            out.push(t[i]);
            i += 1;
            continue;
        }
        let k = skip_while(t.get(j..), is_py_space, j);
        if t.get(k) != Some(&')') {
            out.push(t[i]);
            i += 1;
            continue;
        }
        out.push_str("& ");
        out.push_str(&name);
        i = k + 1;
    }
    out
}

fn skip_while(slice: Option<&[char]>, mut pred: impl FnMut(char) -> bool, base: usize) -> usize {
    let mut j = base;
    if let Some(s) = slice {
        for &c in s {
            if pred(c) {
                j += 1;
            } else {
                break;
            }
        }
    }
    j
}

/// Drop cmd variables inside a word: `%name%` / `!name!` touching an ASCII
/// letter on either side. (`_WIN_SPLIT_VAR`.)
fn drop_split_vars(text: &str) -> String {
    fn var_end(t: &[char], i: usize, close: char) -> Option<usize> {
        // Name: [A-Za-z_][\w#$@.{}()-]*, optional :suffix, close.
        let n = t.len();
        let mut j = i;
        if !(t.get(j).is_some_and(|c| c.is_ascii_alphabetic() || *c == '_')) {
            return None;
        }
        j += 1;
        while j < n && (is_py_word(t[j]) || matches!(t[j], '#' | '$' | '@' | '.' | '{' | '}' | '(' | ')' | '-')) {
            j += 1;
        }
        if t.get(j) == Some(&':') {
            j += 1;
            while j < n && t[j] != close && t[j] != '\r' && t[j] != '\n' {
                j += 1;
            }
        }
        if t.get(j) == Some(&close) {
            Some(j + 1)
        } else {
            None
        }
    }
    let t: Vec<char> = text.chars().collect();
    let n = t.len();
    let mut out = String::new();
    let mut i = 0;
    while i < n {
        let c = t[i];
        if c == '%' || c == '!' {
            if let Some(end) = var_end(&t, i + 1, c) {
                let before = i > 0 && t[i - 1].is_ascii_alphabetic();
                let after = t.get(end).is_some_and(|x| x.is_ascii_alphabetic());
                if before || after {
                    i = end;
                    continue;
                }
            }
        }
        out.push(c);
        i += 1;
    }
    out
}

/// Undo cmd caret/backtick escapes and quote splitting; with `expand`, also
/// join string-built command names and drop in-word cmd variables.
fn normalize_windows_for_deny(text: &str, expand: bool) -> String {
    let out = caret_line_sub(text);
    let out = backtick_line_sub(&out);
    let out = if expand { join_built_calls(&out) } else { out };
    let out = quoted_sub(&out);
    let out = cmd_quote_caret_sub(&out);
    let out = drop_escapes(&out);
    if expand {
        drop_split_vars(&out)
    } else {
        out
    }
}

/// Raw, normalized and expanded readings, each once.
fn windows_deny_texts(text: &str) -> Vec<String> {
    let normalized = normalize_windows_for_deny(text, false);
    let expanded = normalize_windows_for_deny(text, true);
    let mut out = vec![text.to_string()];
    for t in [normalized, expanded] {
        if !out.contains(&t) {
            out.push(t);
        }
    }
    out
}

/// Caret/backtick line ends become a space, quotes around a bare word go,
/// every cmd `^` goes, backtick before word char goes.
fn windows_caret_reading(text: &str) -> String {
    let out = escape_line_sub(text);
    let out = quoted_sub(&out);
    let out = cmd_quote_caret_sub(&out);
    let chars: Vec<char> = drop_carets(&out).chars().collect();
    let mut result = String::with_capacity(chars.len());
    for (i, &c) in chars.iter().enumerate() {
        let next = chars
            .get(i + 1)
            .is_some_and(|n| n.is_ascii_alphanumeric() || matches!(n, '_' | '.' | '-'));
        if !(c == '`' && next) {
            result.push(c);
        }
    }
    result
}

fn has_escape_or_quote(text: &str) -> bool {
    text.contains(['^', '`', '\'', '"'])
}

/// Undo shell obfuscation for the deny check only; the typed text is unchanged.
pub fn normalize_for_deny(text: &str) -> String {
    let out = ifs_sub(text);
    let out = continuation_sub(&out);
    let mut readings: Vec<String> = vec![ansi_c_strings_v1(&out)];
    for (quotes, cut, legacy) in [
        (true, true, false),
        (true, false, false),
        (true, true, true),
        (true, false, true),
        (false, true, false),
        (false, false, false),
    ] {
        let r = ansi_c_reading(&out, quotes, cut, legacy);
        if !readings.contains(&r) {
            readings.push(r);
        }
    }
    let mut done: Vec<String> = vec![];
    for r in readings {
        let r = quoted_sub(&r);
        let r = escape_sub(&r);
        if !done.contains(&r) {
            done.push(r);
        }
    }
    done.join(READINGS_SEP)
}

// ---------------------------------------------------------------------------
// Risky-word floor, protected-app check & target classification
// (Ported from freefall@67d375713405aab12cea4bc5eadab121d822af71:
//  src/freefall/decide/local.py)
// ---------------------------------------------------------------------------

fn lookup_char_map(table: &[(char, char)], c: char) -> Option<char> {
    table
        .iter()
        .find_map(|&(from, to)| (from == c).then_some(to))
}

fn lookup_expand(c: char) -> Option<&'static str> {
    for &(from, to) in data::CASEFOLD_EXPAND {
        if from == c {
            return Some(to);
        }
    }
    None
}

/// NFKC-fold compatibility forms (fullwidth, mathematical bold, ligatures),
/// drop invisible format/mark characters, and apply Unicode casefold.
pub fn normalize_risky(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for c in text.chars() {
        let mapped = lookup_char_map(data::NFKC_FOLD, c).unwrap_or(c);
        if is_deny_mark(mapped) {
            continue;
        }
        if let Some(exp) = lookup_expand(mapped) {
            out.push_str(exp);
        } else {
            for lc in mapped.to_lowercase() {
                out.push(lc);
            }
        }
    }
    out
}

/// Strip Unicode combining marks (`Mn`) and collapse composed NFD pairs
/// present in `data::COMPOSE` (e.g. `SUBMİT` -> `submit`).
pub fn strip_combining_marks(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for c in text.chars() {
        if !is_combining_mark(c) {
            out.push(c);
        }
    }
    out
}

/// Fold Cyrillic and Greek homoglyphs to their Latin lookalikes (`Ѕеnd` -> `Send`).
pub fn fold_lookalikes(text: &str) -> String {
    text.chars()
        .map(|c| lookup_char_map(data::LOOKALIKES, c).unwrap_or(c))
        .collect()
}

/// Match `pat` as a complete word/phrase against `chars` using Python `\w` boundaries.
fn contains_word_boundary(chars: &[char], pat_chars: &[char]) -> bool {
    let plen = pat_chars.len();
    if plen == 0 || plen > chars.len() {
        return false;
    }
    let mut i = 0;
    while i + plen <= chars.len() {
        if chars[i..i + plen] == *pat_chars {
            let start_ok = i == 0 || !is_py_word(chars[i - 1]);
            let end_ok = i + plen == chars.len() || !is_py_word(chars[i + plen]);
            if start_ok && end_ok {
                return true;
            }
        }
        i += 1;
    }
    false
}

/// Remove the safe accented Spanish verb `pagó` ("paid") from the mark-stripped
/// copy only, so it does not collapse into `pago` ("payment").
fn strip_marked_safe(text: &str) -> String {
    let needle = "pagó";
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(idx) = rest.find(needle) {
        let before = &rest[..idx];
        let after = &rest[idx + needle.len()..];
        let start_ok = before.chars().next_back().is_none_or(|c| !is_py_word(c));
        let end_ok = after.chars().next().is_none_or(|c| !is_py_word(c));
        out.push_str(before);
        if start_ok && end_ok {
            out.push(' ');
        } else {
            out.push_str(needle);
        }
        rest = after;
    }
    out.push_str(rest);
    out
}

fn contains_ko_amho_risky(text: &str) -> bool {
    let mut rest = text;
    let needle = data::RISKY_KO_AMHO;
    while let Some(idx) = rest.find(needle) {
        let after = &rest[idx + needle.len()..];
        // `암호(?!화)` — Korean "password" is risky; "encryption" (`암호화`) is not.
        if !after.starts_with('화') {
            return true;
        }
        rest = after;
    }
    false
}

fn match_risky_single(text: &str) -> bool {
    let chars: Vec<char> = text.chars().collect();
    for word in data::RISKY_EN_WORDS
        .iter()
        .chain(data::RISKY_EN_PHRASES.iter())
        .chain(data::RISKY_I18N_WORDS.iter())
        .chain(data::RISKY_I18N_PHRASES.iter())
    {
        let pat: Vec<char> = word.chars().collect();
        if contains_word_boundary(&chars, &pat) {
            return true;
        }
    }
    for sub in data::RISKY_PLAIN_SUBS {
        if text.contains(sub) {
            return true;
        }
    }
    contains_ko_amho_risky(text)
}

/// Risky-action floor across 10 languages (en, es, fr, de, pt, ru, ar, hi, zh,
/// ja, ko) with NFKC folding, invisible-mark stripping, combining-mark stripping,
/// and Cyrillic/Greek lookalike folding. Underscores are treated as spaces so
/// accessibility IDs such as `send_button` match cleanly.
pub fn is_risky_text(text: &str) -> bool {
    let norm = normalize_risky(text).replace('_', " ");
    let stripped = strip_combining_marks(&strip_marked_safe(&norm));
    for candidate in [norm.as_str(), stripped.as_str()] {
        if match_risky_single(candidate) {
            return true;
        }
        let folded = fold_lookalikes(candidate);
        if folded != candidate && match_risky_single(&folded) {
            return true;
        }
    }
    false
}

/// Returns `true` when a dialog button label backs out of a risky prompt
/// (e.g. "Cancel", "No", "Don't delete", "Keep file").
pub fn is_backs_out_label(text: &str) -> bool {
    let norm = normalize_risky(text);
    let trimmed = norm.trim();
    if trimmed.is_empty() {
        return false;
    }
    if data::BACKS_OUT_WORDS.contains(&trimmed) {
        return true;
    }
    // `don['’]?t\b.*` / `keep\b.*`
    if let Some(rest) = trimmed
        .strip_prefix("don't")
        .or_else(|| trimmed.strip_prefix("don\u{2019}t"))
        .or_else(|| trimmed.strip_prefix("dont"))
    {
        if rest.is_empty() || rest.starts_with(is_py_space) {
            return true;
        }
    }
    if let Some(rest) = trimmed.strip_prefix("keep") {
        if rest.is_empty() || rest.starts_with(is_py_space) {
            return true;
        }
    }
    false
}

/// Returns `true` when an element name/label hints at a sensitive credential,
/// payment, or secret field.
pub fn is_sensitive_target(text: &str) -> bool {
    let norm = normalize_risky(text).replace('_', " ");
    let chars: Vec<char> = norm.chars().collect();
    for stem in data::SENSITIVE_LATIN_STEMS
        .iter()
        .chain(data::SENSITIVE_OTHER_STEMS.iter())
    {
        if norm.contains(stem) {
            return true;
        }
    }
    for word in data::SENSITIVE_SHORT_WORDS {
        let pat: Vec<char> = word.chars().collect();
        if contains_word_boundary(&chars, &pat) {
            return true;
        }
    }
    false
}

/// Returns `true` when an element label looks like a chat composer or terminal
/// where pressing Enter / typing a newline can send or execute immediately.
pub fn is_chat_or_terminal_name(text: &str) -> bool {
    let norm = normalize_risky(text).replace('_', " ");
    let chars: Vec<char> = norm.chars().collect();
    for word in data::CHAT_LIKE_WORDS
        .iter()
        .chain(data::TERMINAL_LIKE_WORDS.iter())
    {
        let pat: Vec<char> = word.chars().collect();
        if contains_word_boundary(&chars, &pat) {
            return true;
        }
    }
    false
}

/// Case-insensitive basename check against `dive.protected_apps` (R2).
pub fn is_protected_app(app_or_path: &str, protected_apps: &[String]) -> bool {
    let trimmed = app_or_path.trim().trim_matches('"').trim_matches('\'');
    if trimmed.is_empty() {
        return false;
    }
    let base = trimmed
        .rsplit(['\\', '/'])
        .next()
        .unwrap_or(trimmed)
        .to_ascii_lowercase();
    protected_apps.iter().any(|entry| {
        let entry_base = entry
            .trim()
            .rsplit(['\\', '/'])
            .next()
            .unwrap_or(entry)
            .to_ascii_lowercase();
        !entry_base.is_empty() && base == entry_base
    })
}

#[cfg(test)]
mod floor_tests {
    use super::*;

    #[test]
    fn risky_word_floor_covers_ten_languages_and_evasion() {
        for risky in [
            "Delete all",
            "send_button",
            "Pay now",
            "Eliminar",
            "Supprimer",
            "Löschen",
            "Excluir",
            "Удалить",
            "حذف",
            "हटाएं",
            "删除",
            "送信",
            "삭제",
            "비밀번호",
            // NFKC fullwidth + zero-width space + Turkish dotted İ + Cyrillic lookalikes.
            "Ｓｅｎｄ",
            "d\u{200b}elete",
            "SUBM\u{130}T",
            "\u{405}\u{435}nd",
        ] {
            assert!(is_risky_text(risky), "expected risky: {risky:?}");
        }

        for safe in ["Next", "Open settings", "Scroll down", "pagó", "암호화"] {
            assert!(!is_risky_text(safe), "expected safe: {safe:?}");
        }
    }

    #[test]
    fn backs_out_and_protected_apps_work() {
        assert!(is_backs_out_label("Cancel"));
        assert!(is_backs_out_label("Don't delete"));
        assert!(is_backs_out_label("Keep file"));
        assert!(is_backs_out_label("取消"));
        assert!(!is_backs_out_label("Delete all"));

        let protected = vec!["1password.exe".to_owned(), "KeePassXC.exe".to_owned()];
        assert!(is_protected_app(
            r"C:\Program Files\1Password\1Password.exe",
            &protected
        ));
        assert!(is_protected_app("keepassxc.exe", &protected));
        assert!(!is_protected_app("notepad.exe", &protected));
    }
}
