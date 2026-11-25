//! Safe FTS5 query sanitization and deterministic industrial query expansion.

use std::collections::BTreeSet;

const STOPWORDS: &[&str] = &[
    "a", "about", "an", "and", "are", "as", "at", "be", "been", "being", "between", "but", "by",
    "can", "could", "did", "do", "does", "during", "for", "from", "give", "had", "has", "have",
    "how", "in", "into", "is", "it", "its", "may", "me", "might", "must", "my", "not", "of", "on",
    "or", "our", "please", "shall", "should", "show", "tell", "that", "the", "their", "there",
    "these", "they", "this", "those", "to", "was", "we", "were", "what", "when", "where", "which",
    "who", "whom", "whose", "why", "will", "with", "would", "you", "your",
];

const SYNONYM_GROUPS: &[&[&str]] = &[
    &[
        "overheat",
        "overheating",
        "thermal",
        "temperature",
        "temp",
        "hot",
        "heat",
        "heating",
        "discolored",
    ],
    &[
        "vibration",
        "vibratory",
        "vibrating",
        "shake",
        "shaking",
        "oscillation",
        "rms",
        "amplitude",
        "mm/s",
    ],
    &[
        "trip",
        "tripped",
        "shutdown",
        "isolate",
        "isolation",
        "emergency",
        "critical",
        "stop",
        "outage",
        "excursion",
    ],
    &[
        "warning", "alert", "caution", "elevated", "advisory", "abnormal", "spike",
    ],
    &[
        "threshold",
        "limit",
        "ceiling",
        "setpoint",
        "spec",
        "specification",
        "baseline",
        "max",
        "maximum",
    ],
    &[
        "inspect",
        "inspection",
        "examine",
        "examination",
        "audit",
        "scan",
        "nameplate",
        "stamped",
    ],
    &[
        "maintenance",
        "maintain",
        "repair",
        "service",
        "overhaul",
        "remediation",
        "corrective",
    ],
    &[
        "seal", "leak", "leakage", "weeping", "damp", "packing", "gland", "gasket",
    ],
    &["bearing", "journal", "thrust", "sleeve", "housing"],
    &[
        "lubrication",
        "lubricant",
        "lube",
        "oil",
        "grease",
        "cooler",
    ],
    &[
        "cavitation",
        "vapor",
        "crackling",
        "suction",
        "strainer",
        "impeller",
    ],
    &[
        "misalignment",
        "alignment",
        "align",
        "unbalance",
        "imbalance",
        "coupling",
        "rotor",
        "shaft",
    ],
    &["pump", "centrifugal", "booster"],
    &["turbine", "rotor", "steam"],
    &[
        "pressure",
        "psi",
        "bar",
        "kpa",
        "relief",
        "psv",
        "pulsation",
    ],
    &["flow", "flowrate", "flowmeter", "transmitter", "lpm"],
    &[
        "restart",
        "restarting",
        "startup",
        "energize",
        "authorization",
        "sign-off",
    ],
    &[
        "schedule",
        "interval",
        "frequency",
        "shift",
        "hourly",
        "calibration",
    ],
    &["review", "unverified", "ocr", "vlm", "handwritten"],
];

/// Sanitize a raw user search string into a valid SQLite FTS5 `MATCH` expression.
///
/// Each alphanumeric-containing whitespace token is auto-quoted (so hyphenated and slashed
/// industrial tags like `P-12` and `P-101A/B` become `"P-12"` and `"P-101A/B"` rather than
/// FTS5 negation/operator syntax). Returns `None` if no searchable tokens remain.
pub fn sanitize_fts5_query(raw: &str) -> Option<String> {
    let mut quoted_terms = Vec::new();

    for piece in raw.split_whitespace() {
        let cleaned = clean_token(piece);
        if cleaned.is_empty() || !cleaned.chars().any(|c| c.is_alphanumeric()) {
            continue;
        }
        quoted_terms.push(quote_fts_term(&cleaned));
    }

    if quoted_terms.is_empty() {
        None
    } else {
        Some(quoted_terms.join(" "))
    }
}

/// Sanitize a natural-language query into an FTS5 implicit-AND expression over content terms
/// (removing conversational stopwords like `"what"`, `"is"`, `"the"`, `"for"`).
///
/// Falls back to [`sanitize_fts5_query`] if every token was a stopword.
pub fn sanitize_fts5_content_query(raw: &str) -> Option<String> {
    let tokens = extract_cleaned_tokens(raw);
    if tokens.is_empty() {
        return None;
    }
    let content: Vec<String> = tokens.into_iter().filter(|t| !is_stopword(t)).collect();
    if content.is_empty() {
        return sanitize_fts5_query(raw);
    }
    let quoted: Vec<String> = content.into_iter().map(|t| quote_fts_term(&t)).collect();
    Some(quoted.join(" "))
}

/// Build a high-precision conjunctive FTS5 `AND` query where each content token is expanded
/// into an `OR` group of its stem, prefix wildcard, and industrial synonyms:
/// `(t1 OR syn1...) AND (t2 OR syn2...)`.
///
/// Preserves conjunctive precision (`"P-12 vibration"` only matches chunks satisfying both the
/// `P-12` clause and the `vibration`/`vibration_rms_mm_s` clause) while closing terminology gaps.
pub fn build_expanded_fts5_and_query(raw: &str) -> Option<String> {
    let content = extract_content_tokens(raw);
    if content.is_empty() {
        return None;
    }

    let mut clauses = Vec::with_capacity(content.len());
    for tok in &content {
        let mut group_terms = BTreeSet::new();
        expand_single_token(&mut group_terms, tok);
        if group_terms.len() == 1 {
            clauses.push(group_terms.into_iter().next().unwrap());
        } else if !group_terms.is_empty() {
            let inner = group_terms.into_iter().collect::<Vec<_>>().join(" OR ");
            clauses.push(format!("({inner})"));
        }
    }

    if clauses.is_empty() {
        None
    } else {
        Some(clauses.join(" AND "))
    }
}

/// Build a relaxed FTS5 `OR` fallback query over non-stopword tokens, underscore segments,
/// basic morphological variants, curated industrial synonym groups, and optional
/// 1-hop graph neighbor tags (used only when conjunctive queries find zero matches).
pub fn build_expanded_fts5_or_query(raw: &str, neighbor_tags: &[String]) -> Option<String> {
    let content = extract_content_tokens(raw);
    if content.is_empty() && neighbor_tags.is_empty() {
        return None;
    }

    let mut terms = BTreeSet::new();
    for tok in &content {
        expand_single_token(&mut terms, tok);
    }

    for tag in neighbor_tags.iter().take(6) {
        let cleaned = clean_token(tag);
        if !cleaned.is_empty() && cleaned.chars().any(|c| c.is_alphanumeric()) {
            terms.insert(quote_fts_term(&cleaned));
        }
    }

    if terms.is_empty() {
        None
    } else {
        Some(terms.into_iter().collect::<Vec<_>>().join(" OR "))
    }
}

fn extract_content_tokens(raw: &str) -> Vec<String> {
    let tokens = extract_cleaned_tokens(raw);
    if tokens.is_empty() {
        return tokens;
    }
    let content: Vec<String> = tokens.iter().filter(|t| !is_stopword(t)).cloned().collect();
    if content.is_empty() {
        tokens
    } else {
        content
    }
}

fn expand_single_token(terms: &mut BTreeSet<String>, tok: &str) {
    terms.insert(quote_fts_term(tok));

    // Allow underscore-delimited field names (e.g. bearing_temperature_c) to match base words.
    if tok.contains('_') {
        for part in tok.split('_') {
            let p = clean_token(part);
            if p.len() >= 2 && !is_stopword(&p) {
                insert_term_and_synonyms(terms, &p);
            }
        }
    } else {
        insert_term_and_synonyms(terms, tok);
    }
}

fn insert_term_and_synonyms(terms: &mut BTreeSet<String>, token: &str) {
    let lower = token.to_ascii_lowercase();
    let stem = simple_stem(&lower);

    terms.insert(quote_fts_term(token));
    if stem != lower && stem.len() >= 3 {
        terms.insert(quote_fts_term(&stem));
    }

    // Prefix matching lets `"bearing"` match `bearing_temperature_c` and `"vibrat"` match `vibration_rms_mm_s`.
    if lower.len() >= 5 && lower.bytes().all(|b| b.is_ascii_alphanumeric()) {
        terms.insert(format!("\"{lower}\"*"));
    }
    if stem.len() >= 5 && stem.bytes().all(|b| b.is_ascii_alphanumeric()) {
        terms.insert(format!("\"{stem}\"*"));
    }

    for group in SYNONYM_GROUPS {
        let matches_group = group.iter().any(|&w| w == lower || w == stem);
        if matches_group {
            for &syn in *group {
                terms.insert(quote_fts_term(syn));
                if syn.len() >= 5 && syn.bytes().all(|b| b.is_ascii_alphanumeric()) {
                    terms.insert(format!("\"{syn}\"*"));
                }
            }
        }
    }
}

fn simple_stem(lower: &str) -> String {
    if lower.len() > 5 && lower.ends_with("ies") {
        format!("{}y", &lower[..lower.len() - 3])
    } else if lower.len() > 5 && lower.ends_with("ing") {
        lower[..lower.len() - 3].to_string()
    } else if lower.len() > 5 && lower.ends_with("ed") {
        lower[..lower.len() - 2].to_string()
    } else if lower.len() > 4 && lower.ends_with('s') && !lower.ends_with("ss") {
        lower[..lower.len() - 1].to_string()
    } else {
        lower.to_string()
    }
}

fn extract_cleaned_tokens(raw: &str) -> Vec<String> {
    raw.split_whitespace()
        .map(clean_token)
        .filter(|cleaned| !cleaned.is_empty() && cleaned.chars().any(|c| c.is_alphanumeric()))
        .collect()
}

fn is_stopword(token: &str) -> bool {
    let lower = token.to_ascii_lowercase();
    STOPWORDS.binary_search(&lower.as_str()).is_ok()
}

fn quote_fts_term(cleaned: &str) -> String {
    let escaped = cleaned.replace('"', "\"\"");
    format!("\"{escaped}\"")
}

fn clean_token(token: &str) -> String {
    let is_edge_noise = |c: char| {
        c.is_control()
            || matches!(
                c,
                '"' | '\''
                    | '('
                    | ')'
                    | '['
                    | ']'
                    | '{'
                    | '}'
                    | ','
                    | ';'
                    | '?'
                    | '!'
                    | ':'
                    | '*'
                    | '^'
                    | '+'
                    | '.'
            )
    };

    token
        .trim_matches(is_edge_noise)
        .chars()
        .filter(|c| !c.is_control())
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn quotes_hyphenated_and_slashed_tags() {
        assert_eq!(sanitize_fts5_query("P-12").as_deref(), Some("\"P-12\""));
        assert_eq!(
            sanitize_fts5_query("P-101A/B").as_deref(),
            Some("\"P-101A/B\"")
        );
        assert_eq!(
            sanitize_fts5_query("check P-12 and P-101A/B").as_deref(),
            Some("\"check\" \"P-12\" \"and\" \"P-101A/B\"")
        );
    }

    #[test]
    fn strips_syntax_breakers_and_handles_empty() {
        assert_eq!(sanitize_fts5_query("   --- *** () \"\" "), None);
        assert_eq!(
            sanitize_fts5_query("(P-12)? OR \"unclosed").as_deref(),
            Some("\"P-12\" \"OR\" \"unclosed\"")
        );
    }

    #[test]
    fn content_query_strips_stopwords_and_expansion_adds_synonyms() {
        assert_eq!(
            sanitize_fts5_content_query("What is the vibration limit for P-12?").as_deref(),
            Some("\"vibration\" \"limit\" \"P-12\"")
        );
        let expanded = build_expanded_fts5_or_query(
            "What causes bearing overheating on P-12?",
            &["HX-201".into()],
        )
        .expect("expanded query");
        assert!(expanded.contains("\"P-12\""));
        assert!(expanded.contains("\"HX-201\""));
        assert!(expanded.contains("\"temperature\"*"));
        assert!(expanded.contains(" OR "));
    }
}
