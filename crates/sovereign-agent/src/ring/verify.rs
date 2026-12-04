use crate::ring::types::{RingError, RingResult};
use regex::Regex;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::{BTreeMap, HashSet};
use std::sync::OnceLock;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct UnsupportedClaim {
    pub text: String,
    pub reason: String,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct VerifierReport {
    pub ok: bool,
    pub unsupported: Vec<UnsupportedClaim>,
}

/// Replace `{{fact_name}}` placeholders in `text`. Unknown placeholders fail with `invalid_input`.
pub fn substitute_facts(text: &str, facts: &BTreeMap<String, String>) -> RingResult<String> {
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(start) = rest.find("{{") {
        out.push_str(&rest[..start]);
        let after = &rest[start + 2..];
        let Some(end) = after.find("}}") else {
            return Err(RingError::invalid_input("unclosed fact placeholder '{{'"));
        };
        let key = after[..end].trim();
        let Some(val) = facts.get(key) else {
            return Err(RingError::invalid_input(format!(
                "unknown fact placeholder '{{{{{key}}}}}'"
            )));
        };
        out.push_str(val);
        rest = &after[end + 2..];
    }
    out.push_str(rest);
    Ok(out)
}

pub fn build_run_evidence(
    prompt: &str,
    facts: &BTreeMap<String, String>,
    step_outputs: &BTreeMap<String, Value>,
) -> String {
    let mut parts = Vec::new();
    parts.push(prompt.to_owned());
    for v in facts.values() {
        parts.push(v.clone());
    }
    for val in step_outputs.values() {
        collect_json_strings(val, &mut parts);
    }
    parts.join("\n")
}

fn collect_json_strings(val: &Value, out: &mut Vec<String>) {
    match val {
        Value::String(s) => out.push(s.clone()),
        Value::Number(n) => out.push(n.to_string()),
        Value::Array(arr) => {
            for item in arr {
                collect_json_strings(item, out);
            }
        }
        Value::Object(map) => {
            for (k, v) in map {
                out.push(k.clone());
                collect_json_strings(v, out);
            }
        }
        Value::Bool(_) | Value::Null => {}
    }
}

fn date_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"\b\d{4}-\d{2}-\d{2}\b").unwrap())
}

fn time_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"\b\d{1,2}:\d{2}\b").unwrap())
}

fn id_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| {
        Regex::new(r"\b(?:[A-Za-z][A-Za-z0-9]*(?:-[A-Za-z0-9]+)+|\d+(?:-[A-Za-z][A-Za-z0-9]*)+|[A-Za-z]{2,}\d+[A-Za-z0-9]*)\b").unwrap()
    })
}

fn num_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"\d[\d,]*(?:\.\d+)?%?").unwrap())
}

fn normalize_numeral(tok: &str) -> String {
    let bare = tok.strip_suffix('%').unwrap_or(tok).replace(',', "");
    if let Some((int_part, frac_part)) = bare.split_once('.') {
        let trimmed_frac = frac_part.trim_end_matches('0');
        if trimmed_frac.is_empty() {
            int_part.to_owned()
        } else {
            format!("{int_part}.{trimmed_frac}")
        }
    } else {
        bare
    }
}

fn has_letter_and_digit(s: &str) -> bool {
    let mut has_alpha = false;
    let mut has_digit = false;
    for b in s.bytes() {
        if b.is_ascii_alphabetic() {
            has_alpha = true;
        } else if b.is_ascii_digit() {
            has_digit = true;
        }
    }
    has_alpha && has_digit
}

fn overlaps_any(start: usize, end: usize, spans: &[(usize, usize)]) -> bool {
    spans.iter().any(|&(s, e)| start < e && end > s)
}

/// Verify numerals (3+ digits, decimal point, or `%`), dates, times, and alphanumeric-hyphen
/// identifiers in `text` against `evidence` (WORKPACKAGES RING-08 #2, CONTRACTS C8.5).
pub fn check_numerals(text: &str, evidence: &str) -> VerifierReport {
    let ev_dates: HashSet<&str> = date_re().find_iter(evidence).map(|m| m.as_str()).collect();
    let ev_times: HashSet<&str> = time_re().find_iter(evidence).map(|m| m.as_str()).collect();
    let ev_ids: HashSet<&str> = id_re()
        .find_iter(evidence)
        .map(|m| m.as_str())
        .filter(|s| has_letter_and_digit(s))
        .collect();
    let ev_nums: HashSet<String> = num_re()
        .find_iter(evidence)
        .map(|m| normalize_numeral(m.as_str()))
        .collect();

    let mut covered: Vec<(usize, usize)> = Vec::new();
    let mut unsupported: Vec<UnsupportedClaim> = Vec::new();

    for m in date_re().find_iter(text) {
        covered.push((m.start(), m.end()));
        if !ev_dates.contains(m.as_str()) {
            unsupported.push(UnsupportedClaim {
                text: m.as_str().to_owned(),
                reason: "date not found in evidence".to_owned(),
            });
        }
    }

    for m in time_re().find_iter(text) {
        if overlaps_any(m.start(), m.end(), &covered) {
            continue;
        }
        covered.push((m.start(), m.end()));
        if !ev_times.contains(m.as_str()) {
            unsupported.push(UnsupportedClaim {
                text: m.as_str().to_owned(),
                reason: "time not found in evidence".to_owned(),
            });
        }
    }

    for m in id_re().find_iter(text) {
        if !has_letter_and_digit(m.as_str()) || overlaps_any(m.start(), m.end(), &covered) {
            continue;
        }
        covered.push((m.start(), m.end()));
        if !ev_ids.contains(m.as_str()) {
            unsupported.push(UnsupportedClaim {
                text: m.as_str().to_owned(),
                reason: "identifier not found in evidence".to_owned(),
            });
        }
    }

    for m in num_re().find_iter(text) {
        if overlaps_any(m.start(), m.end(), &covered) {
            continue;
        }
        let tok = m.as_str();
        let digit_count = tok.bytes().filter(|b| b.is_ascii_digit()).count();
        let significant = digit_count >= 3 || tok.contains('.') || tok.ends_with('%');
        if !significant {
            continue;
        }
        let norm = normalize_numeral(tok);
        if !ev_nums.contains(&norm) {
            unsupported.push(UnsupportedClaim {
                text: tok.to_owned(),
                reason: "number not found in evidence".to_owned(),
            });
        }
    }

    VerifierReport {
        ok: unsupported.is_empty(),
        unsupported,
    }
}
