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

#![forbid(unsafe_code)]

use std::collections::BTreeSet;

/// STUB (TDD red): full API surface with wrong answers.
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

/// STUB (TDD red).
#[derive(Debug, Clone, Default, PartialEq)]
pub struct DiveCommand {
    pub verb: String,
    pub text: Option<String>,
    pub keys: Option<Vec<String>>,
    pub key: Option<String>,
    pub modifier: Option<bool>,
}

/// STUB (TDD red).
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

/// STUB (TDD red).
#[derive(Debug, Clone, PartialEq)]
pub struct DiveVerdict {
    pub action: DiveAction,
    pub reason: String,
}

/// STUB (TDD red).
#[derive(Debug, Clone)]
pub struct DiveRules {
    pub platform: DivePlatform,
    pub mode: String,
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

    pub fn rule_check(&self, _cmd: &DiveCommand, _held: &[String]) -> Option<DiveVerdict> {
        None
    }

    pub fn closes(&self, _cmd: &DiveCommand, _held: &[String]) -> Option<String> {
        None
    }

    pub fn without_confirmations(
        &self,
        _cmd: &DiveCommand,
        v: DiveVerdict,
        _held: &[String],
    ) -> DiveVerdict {
        v
    }

    pub fn needs_risk_check(&self, _cmd: &DiveCommand, _held: &[String]) -> bool {
        false
    }

    pub fn note_ran(&mut self, _cmd: &DiveCommand) {}
}

/// STUB (TDD red).
pub fn normalize_for_deny(text: &str) -> String {
    text.to_string()
}

/// STUB (TDD red).
pub fn deny_text(_text: &str) -> bool {
    false
}

/// STUB (TDD red).
pub fn windows_deny_text(_text: &str) -> bool {
    false
}

/// STUB (TDD red).
pub fn windows_asks(_text: &str) -> bool {
    false
}

/// STUB (TDD red).
pub fn prose_start(_text: &str) -> bool {
    false
}

/// STUB (TDD red): ASCII-letter case-fold equivalence for one pattern letter.
pub fn fold_equiv(_letter: char, _c: char) -> bool {
    false
}
