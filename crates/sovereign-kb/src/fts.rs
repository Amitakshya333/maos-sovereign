//! Safe FTS5 query sanitization so arbitrary user queries never trigger SQLite syntax errors.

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
        let escaped = cleaned.replace('"', "\"\"");
        quoted_terms.push(format!("\"{escaped}\""));
    }

    if quoted_terms.is_empty() {
        None
    } else {
        Some(quoted_terms.join(" "))
    }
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
}
