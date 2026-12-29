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

/// Factual evidence derived strictly from verified facts and tool step outputs
/// (excludes the raw user prompt so prompt echoes are checked separately).
pub fn build_factual_evidence(
    facts: &BTreeMap<String, String>,
    step_outputs: &BTreeMap<String, Value>,
) -> String {
    let mut parts = Vec::new();
    for v in facts.values() {
        parts.push(v.clone());
    }
    for val in step_outputs.values() {
        collect_json_strings(val, &mut parts);
    }
    parts.join("\n")
}

fn word_num_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| {
        Regex::new(
            r"(?i)\b(?:(?:twenty|thirty|forty|fifty|sixty|seventy|eighty|ninety)(?:[- ](?:one|two|three|four|five|six|seven|eight|nine))?|eleven|twelve|thirteen|fourteen|fifteen|sixteen|seventeen|eighteen|nineteen|twenty|thirty|forty|fifty|sixty|seventy|eighty|ninety|hundred|thousand|million|billion)\b",
        )
        .unwrap()
    })
}

fn month_date_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| {
        Regex::new(
            r"(?i)\b(?:jan(?:uary)?|feb(?:ruary)?|mar(?:ch)?|apr(?:il)?|may|jun(?:e)?|jul(?:y)?|aug(?:ust)?|sep(?:t(?:ember)?)?|oct(?:ober)?|nov(?:ember)?|dec(?:ember)?)\s+\d{1,2}(?:,\s*\d{4})?\b|\b\d{1,2}\s+(?:jan(?:uary)?|feb(?:ruary)?|mar(?:ch)?|apr(?:il)?|may|jun(?:e)?|jul(?:y)?|aug(?:ust)?|sep(?:t(?:ember)?)?|oct(?:ober)?|nov(?:ember)?|dec(?:ember)?)(?:\s+\d{4})?\b",
        )
        .unwrap()
    })
}

/// Verify numerals, dates (ISO and month-name), times, alphanumeric identifiers, and
/// word-numbers against `factual_evidence`, permitting verbatim echo of tokens from `user_prompt`.
pub fn check_numerals_with_prompt(
    text: &str,
    factual_evidence: &str,
    user_prompt: &str,
) -> VerifierReport {
    let combined_echo = if user_prompt.trim().is_empty() {
        factual_evidence.to_owned()
    } else if factual_evidence.trim().is_empty() {
        user_prompt.to_owned()
    } else {
        format!("{factual_evidence}\n{user_prompt}")
    };
    let mut report = check_numerals(text, &combined_echo);
    let ev_lower = combined_echo.to_ascii_lowercase();

    for m in month_date_re().find_iter(text) {
        let norm = m.as_str().to_ascii_lowercase();
        if !ev_lower.contains(&norm)
            && !report
                .unsupported
                .iter()
                .any(|c| c.text.eq_ignore_ascii_case(m.as_str()))
        {
            report.unsupported.push(UnsupportedClaim {
                text: m.as_str().to_owned(),
                reason: "date not found in evidence".to_owned(),
            });
        }
    }

    for m in word_num_re().find_iter(text) {
        let tok = m.as_str().to_ascii_lowercase();
        if !contains_bounded_token(&ev_lower, &tok)
            && !report
                .unsupported
                .iter()
                .any(|c| c.text.eq_ignore_ascii_case(m.as_str()))
        {
            report.unsupported.push(UnsupportedClaim {
                text: m.as_str().to_owned(),
                reason: "word-number not found in evidence".to_owned(),
            });
        }
    }

    report.ok = report.unsupported.is_empty();
    report
}

pub const UNVERIFIED_FIGURE_SPAN: &str = "[unverified figure]";

/// Replace only offending token spans in `text` with [`UNVERIFIED_FIGURE_SPAN`],
/// preserving surrounding prose without leaving unsupported numerals in place.
pub fn replace_unsupported_spans(text: &str, unsupported: &[UnsupportedClaim]) -> String {
    if unsupported.is_empty() {
        return text.to_owned();
    }
    let mut needles: Vec<&str> = unsupported.iter().map(|c| c.text.as_str()).collect();
    needles.sort_by_key(|n| std::cmp::Reverse(n.len()));
    let mut out = text.to_owned();
    for needle in needles {
        if needle.is_empty() {
            continue;
        }
        let mut rebuilt = String::with_capacity(out.len());
        let mut offset = 0usize;
        let out_lower = out.to_ascii_lowercase();
        let needle_lower = needle.to_ascii_lowercase();
        while let Some(pos) = out_lower[offset..].find(&needle_lower) {
            let abs = offset + pos;
            let end = abs + needle.len();
            let before_ok = abs == 0
                || !out[..abs]
                    .chars()
                    .next_back()
                    .is_some_and(|c| c.is_ascii_alphanumeric());
            let after_ok = end == out.len()
                || !out[end..]
                    .chars()
                    .next()
                    .is_some_and(|c| c.is_ascii_alphanumeric());
            if before_ok && after_ok {
                rebuilt.push_str(&out[offset..abs]);
                rebuilt.push_str(UNVERIFIED_FIGURE_SPAN);
                offset = end;
            } else {
                rebuilt.push_str(&out[offset..abs + needle.len().max(1)]);
                offset = abs + needle.len().max(1);
            }
        }
        rebuilt.push_str(&out[offset..]);
        out = rebuilt;
    }
    out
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

/// "2026-05-26T18:05:44Z" hides its date and time from the word boundaries below.
fn split_timestamps(text: &str) -> String {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"\b(\d{4}-\d{2}-\d{2})T(\d{2}:\d{2})").unwrap())
        .replace_all(text, "$1 $2")
        .into_owned()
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

fn list_marker_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"(?m)^[ \t]*\d+[.)][ \t]+").unwrap())
}

fn strip_leading_list_markers(s: &str) -> String {
    list_marker_re()
        .replace_all(s, |caps: &regex::Captures<'_>| " ".repeat(caps[0].len()))
        .into_owned()
}

/// Verify numerals (literal C8.5: every `\d[\d,]*(\.\d+)?%?`), dates, times, and alphanumeric-hyphen
/// identifiers in `text` against `evidence` (WORKPACKAGES RING-08 #2, CONTRACTS C8.5).
/// Leading markdown list markers (`^\s*\d+[.)]\s+`) at line start are stripped prior to checking.
pub fn check_numerals(text: &str, evidence: &str) -> VerifierReport {
    let text_clean = split_timestamps(&strip_leading_list_markers(text));
    let evidence_clean = split_timestamps(&strip_leading_list_markers(evidence));

    let ev_dates: HashSet<&str> = date_re()
        .find_iter(&evidence_clean)
        .map(|m| m.as_str())
        .collect();
    let ev_times: HashSet<&str> = time_re()
        .find_iter(&evidence_clean)
        .map(|m| m.as_str())
        .collect();
    // Filenames join grounded identifiers with separators (`2026-W47_status.docx`):
    // scan a separator-split copy too so labels cited from observed file names
    // verify (R04). Only verbatim evidence tokens are added; absent ones still fail.
    let evidence_id_scan = evidence_clean.replace(&['_', '.'][..], " ");
    let ev_ids: HashSet<&str> = id_re()
        .find_iter(&evidence_id_scan)
        .map(|m| m.as_str())
        .filter(|s| has_letter_and_digit(s))
        .collect();
    // CSV rows put separate numbers side by side ("12000,8000"), so the parts count too.
    let ev_nums: HashSet<String> = num_re()
        .find_iter(&evidence_clean)
        .flat_map(|m| std::iter::once(m.as_str()).chain(m.as_str().split(',')))
        .map(normalize_numeral)
        .collect();

    let mut covered: Vec<(usize, usize)> = Vec::new();
    let mut unsupported: Vec<UnsupportedClaim> = Vec::new();

    for m in date_re().find_iter(&text_clean) {
        covered.push((m.start(), m.end()));
        if !ev_dates.contains(m.as_str()) {
            unsupported.push(UnsupportedClaim {
                text: m.as_str().to_owned(),
                reason: "date not found in evidence".to_owned(),
            });
        }
    }

    for m in time_re().find_iter(&text_clean) {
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

    for m in id_re().find_iter(&text_clean) {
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

    for m in num_re().find_iter(&text_clean) {
        if overlaps_any(m.start(), m.end(), &covered) {
            continue;
        }
        let tok = m.as_str();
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

pub const UNVERIFIED_PROSE_FALLBACK: &str = "I could not verify the figure; see the spreadsheet.";

/// Replace every sentence containing any item in `unsupported` with [`UNVERIFIED_PROSE_FALLBACK`].
pub fn replace_unsupported_sentences(text: &str, unsupported: &[UnsupportedClaim]) -> String {
    if unsupported.is_empty() {
        return text.to_owned();
    }
    let needles: Vec<&str> = unsupported.iter().map(|c| c.text.as_str()).collect();
    let mut out_lines = Vec::new();
    for line in text.lines() {
        if line.trim().is_empty() {
            out_lines.push(String::new());
            continue;
        }
        let sentences = split_sentences_preserving_decimals(line);
        let mut rebuilt = String::new();
        for sent in sentences {
            let trimmed = sent.trim();
            if trimmed.is_empty() {
                continue;
            }
            if !rebuilt.is_empty() {
                rebuilt.push(' ');
            }
            if needles.iter().any(|n| contains_bounded_token(trimmed, n)) {
                rebuilt.push_str(UNVERIFIED_PROSE_FALLBACK);
            } else {
                rebuilt.push_str(trimmed);
            }
        }
        out_lines.push(rebuilt);
    }
    out_lines.join("\n")
}

fn split_sentences_preserving_decimals(line: &str) -> Vec<&str> {
    let bytes = line.as_bytes();
    let mut out = Vec::new();
    let mut start = 0usize;
    let mut i = 0usize;
    while i < bytes.len() {
        let b = bytes[i];
        // A dot inside "sales_q3.csv" or "4.5" does not end a sentence.
        let is_term = matches!(b, b'!' | b'?' | b'.')
            && bytes
                .get(i + 1)
                .is_none_or(|next| !next.is_ascii_alphanumeric());
        if is_term {
            let end = i + 1;
            out.push(&line[start..end]);
            start = end;
        }
        i += 1;
    }
    if start < bytes.len() {
        out.push(&line[start..]);
    }
    out
}

fn contains_bounded_token(haystack: &str, needle: &str) -> bool {
    if needle.is_empty() {
        return false;
    }
    let mut offset = 0usize;
    while let Some(pos) = haystack[offset..].find(needle) {
        let abs = offset + pos;
        let end = abs + needle.len();
        let before_ok = abs == 0
            || !haystack[..abs]
                .chars()
                .next_back()
                .is_some_and(|c| c.is_ascii_alphanumeric());
        let after_ok = end == haystack.len()
            || !haystack[end..]
                .chars()
                .next()
                .is_some_and(|c| c.is_ascii_alphanumeric());
        if before_ok && after_ok {
            return true;
        }
        offset = abs + needle.len().max(1);
    }
    false
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dates_and_times_inside_timestamps_count_as_evidence() {
        let evidence = r#"{"modified":"2026-05-26T18:05:44Z","name":"plan.pdf"}"#;
        assert!(check_numerals("1. plan.pdf, changed 2026-05-26 at 18:05", evidence).ok);
        assert!(!check_numerals("plan.pdf, changed 2026-05-27", evidence).ok);
    }

    #[test]
    fn csv_numbers_count_and_file_names_stay_whole() {
        assert!(check_numerals("Revenue 12,000, cost 8000", "Jul,North,12000,8000").ok);
        assert!(!check_numerals("Revenue 12,001", "Jul,North,12000,8000").ok);
        let bad = check_numerals("See sales_q3.csv. Profit was 99.", "sales_q3.csv").unsupported;
        let out = replace_unsupported_sentences("See sales_q3.csv. Profit was 99.", &bad);
        assert_eq!(
            out,
            format!("See sales_q3.csv. {UNVERIFIED_PROSE_FALLBACK}")
        );
    }

    #[test]
    fn prompt_echo_allowed_and_word_numbers_and_spans_checked() {
        // Repeating a user-typed number stays clean.
        let echo = check_numerals_with_prompt("Comparing the 42 rows.", "", "Check the 42 rows");
        assert!(echo.ok);

        // Hallucinated word-number and month-name date are caught.
        let rep = check_numerals_with_prompt(
            "Revenue grew twenty-three percent on March 14, 2026.",
            "Revenue total 100.",
            "Summarize revenue",
        );
        assert!(!rep.ok);
        let replaced = replace_unsupported_spans(
            "Revenue grew twenty-three percent on March 14, 2026.",
            &rep.unsupported,
        );
        assert!(!replaced.contains("twenty-three"));
        assert!(!replaced.contains("March 14, 2026"));
        assert!(replaced.contains("Revenue grew"));
        assert!(replaced.contains(UNVERIFIED_FIGURE_SPAN));
    }
}
