//! Sensitive Data Redaction Engine (patterned on MAOS `redaction.ts`).
//!
//! Recursively inspects and redacts sensitive credentials, tokens, keys,
//! passwords, and certificates from data structures before canonical
//! hashing, persistence, or audit emission.

use serde_json::{Map, Value};

/// Replacement marker used for redacted secrets.
pub const REDACTED_MARKER: &str = "[REDACTED]";

/// Result of redacting a string or JSON structure.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RedactionResult<T> {
    pub sanitized: T,
    pub redacted_count: usize,
}

/// Check if an object key name indicates sensitive content (case-insensitive).
pub fn is_sensitive_key(key: &str) -> bool {
    matches!(
        key.to_ascii_lowercase().as_str(),
        "password"
            | "passwd"
            | "pwd"
            | "passphrase"
            | "secret"
            | "client_secret"
            | "clientsecret"
            | "api_key"
            | "apikey"
            | "access_token"
            | "accesstoken"
            | "auth_token"
            | "authtoken"
            | "bearer_token"
            | "bearertoken"
            | "session_token"
            | "sessiontoken"
            | "daemon_token"
            | "daemontoken"
            | "authorization"
            | "private_key"
            | "privatekey"
            | "secret_key"
            | "secretkey"
            | "credentials"
    )
}

fn prev_is_alnum(bytes: &[u8], idx: usize) -> bool {
    idx > 0 && bytes[idx - 1].is_ascii_alphanumeric()
}

fn is_key_token_byte(b: u8) -> bool {
    b.is_ascii_alphanumeric() || b == b'_' || b == b'-'
}

fn is_bearer_token_byte(b: u8) -> bool {
    b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'-' | b'+' | b'/' | b'=')
}

fn is_basic_token_byte(b: u8) -> bool {
    b.is_ascii_alphanumeric() || matches!(b, b'+' | b'/' | b'=')
}

fn redact_pem_private_keys(input: &str, count: &mut usize) -> String {
    const BEGIN: &str = "-----BEGIN ";
    const SUFFIX: &str = "PRIVATE KEY-----";
    const END_PREFIX: &str = "-----END ";

    let mut out = String::with_capacity(input.len());
    let mut pos = 0;

    while let Some(rel_start) = input[pos..].find(BEGIN) {
        let start = pos + rel_start;
        let after_begin = start + BEGIN.len();
        if let Some(rel_hdr_end) = input[after_begin..].find(SUFFIX) {
            let label = &input[after_begin..after_begin + rel_hdr_end];
            if label
                .bytes()
                .all(|b| b.is_ascii_uppercase() || b.is_ascii_digit() || b == b' ')
            {
                let body_start = after_begin + rel_hdr_end + SUFFIX.len();
                let mut search = body_start;
                let mut matched_end = None;
                while let Some(rel_end) = input[search..].find(END_PREFIX) {
                    let end_start = search + rel_end;
                    let after_end = end_start + END_PREFIX.len();
                    if let Some(rel_end_suf) = input[after_end..].find(SUFFIX) {
                        let end_label = &input[after_end..after_end + rel_end_suf];
                        if end_label
                            .bytes()
                            .all(|b| b.is_ascii_uppercase() || b.is_ascii_digit() || b == b' ')
                        {
                            matched_end = Some(after_end + rel_end_suf + SUFFIX.len());
                            break;
                        }
                    }
                    search = after_end;
                }
                if let Some(end_finish) = matched_end {
                    out.push_str(&input[pos..start]);
                    out.push_str("[REDACTED_PRIVATE_KEY]");
                    *count += 1;
                    pos = end_finish;
                    continue;
                }
            }
        }
        out.push_str(&input[pos..after_begin]);
        pos = after_begin;
    }

    out.push_str(&input[pos..]);
    out
}

fn redact_prefixed_keys(input: &str, count: &mut usize) -> String {
    let bytes = input.as_bytes();
    let mut out = String::with_capacity(input.len());
    let mut i = 0;
    let mut last = 0;

    while i < bytes.len() {
        if !prev_is_alnum(bytes, i) && bytes[i..].starts_with(b"sk-") {
            let body_start = i + 3;
            let mut end = body_start;
            while end < bytes.len() && is_key_token_byte(bytes[end]) {
                end += 1;
            }
            if end - body_start >= 20 {
                out.push_str(&input[last..i]);
                out.push_str(REDACTED_MARKER);
                *count += 1;
                i = end;
                last = end;
                continue;
            }
        } else if !prev_is_alnum(bytes, i) && bytes[i..].starts_with(b"key-") {
            let body_start = i + 4;
            let mut end = body_start;
            while end < bytes.len() && bytes[end].is_ascii_alphanumeric() {
                end += 1;
            }
            if end - body_start >= 16 {
                out.push_str(&input[last..i]);
                out.push_str(REDACTED_MARKER);
                *count += 1;
                i = end;
                last = end;
                continue;
            }
        }
        let ch_len = input[i..].chars().next().map(|c| c.len_utf8()).unwrap_or(1);
        i += ch_len;
    }

    out.push_str(&input[last..]);
    out
}

fn match_jwt_at(bytes: &[u8], start: usize) -> Option<usize> {
    if !bytes[start..].starts_with(b"eyJ") {
        return None;
    }
    let mut p = start + 3;
    let seg1_start = p;
    while p < bytes.len() && is_key_token_byte(bytes[p]) {
        p += 1;
    }
    if p - seg1_start < 10 || p >= bytes.len() || bytes[p] != b'.' {
        return None;
    }
    p += 1;
    if !bytes[p..].starts_with(b"eyJ") {
        return None;
    }
    p += 3;
    let seg2_start = p;
    while p < bytes.len() && is_key_token_byte(bytes[p]) {
        p += 1;
    }
    if p - seg2_start < 10 || p >= bytes.len() || bytes[p] != b'.' {
        return None;
    }
    p += 1;
    let seg3_start = p;
    while p < bytes.len() && is_key_token_byte(bytes[p]) {
        p += 1;
    }
    if p - seg3_start < 10 {
        return None;
    }
    Some(p)
}

fn redact_jwts_and_aws(input: &str, count: &mut usize) -> String {
    let bytes = input.as_bytes();
    let mut out = String::with_capacity(input.len());
    let mut i = 0;
    let mut last = 0;

    while i < bytes.len() {
        if let Some(jwt_end) = match_jwt_at(bytes, i) {
            out.push_str(&input[last..i]);
            out.push_str("[REDACTED_JWT]");
            *count += 1;
            i = jwt_end;
            last = jwt_end;
            continue;
        }
        if bytes[i..].starts_with(b"AKIA")
            && i + 20 <= bytes.len()
            && bytes[i + 4..i + 20]
                .iter()
                .all(|b| b.is_ascii_digit() || b.is_ascii_uppercase())
        {
            out.push_str(&input[last..i]);
            out.push_str("[REDACTED_AWS_KEY]");
            *count += 1;
            i += 20;
            last = i;
            continue;
        }
        let ch_len = input[i..].chars().next().map(|c| c.len_utf8()).unwrap_or(1);
        i += ch_len;
    }

    out.push_str(&input[last..]);
    out
}

fn redact_auth_headers(input: &str, count: &mut usize) -> String {
    let bytes = input.as_bytes();
    let mut out = String::with_capacity(input.len());
    let mut i = 0;
    let mut last = 0;

    while i < bytes.len() {
        if !prev_is_alnum(bytes, i)
            && i + 6 < bytes.len()
            && bytes[i..i + 6].eq_ignore_ascii_case(b"bearer")
        {
            let mut ws = i + 6;
            while ws < bytes.len() && matches!(bytes[ws], b' ' | b'\t' | b'\r' | b'\n') {
                ws += 1;
            }
            if ws > i + 6 {
                let mut end = ws;
                while end < bytes.len() && is_bearer_token_byte(bytes[end]) {
                    end += 1;
                }
                if end - ws >= 10 {
                    out.push_str(&input[last..i]);
                    out.push_str("Bearer [REDACTED]");
                    *count += 1;
                    i = end;
                    last = end;
                    continue;
                }
            }
        } else if !prev_is_alnum(bytes, i)
            && i + 5 < bytes.len()
            && bytes[i..i + 5].eq_ignore_ascii_case(b"basic")
        {
            let mut ws = i + 5;
            while ws < bytes.len() && matches!(bytes[ws], b' ' | b'\t' | b'\r' | b'\n') {
                ws += 1;
            }
            if ws > i + 5 {
                let mut end = ws;
                while end < bytes.len() && is_basic_token_byte(bytes[end]) {
                    end += 1;
                }
                if end - ws >= 12 {
                    out.push_str(&input[last..i]);
                    out.push_str("Basic [REDACTED]");
                    *count += 1;
                    i = end;
                    last = end;
                    continue;
                }
            }
        }
        let ch_len = input[i..].chars().next().map(|c| c.len_utf8()).unwrap_or(1);
        i += ch_len;
    }

    out.push_str(&input[last..]);
    out
}

fn is_redacted_marker_only(val: &str) -> bool {
    let bytes = val.as_bytes();
    if bytes.len() < 10
        || !bytes[..9].eq_ignore_ascii_case(b"[REDACTED")
        || *bytes.last().unwrap_or(&0) != b']'
    {
        return false;
    }
    // Must be a single bracketed marker like `[REDACTED]` or `[REDACTED_JWT]`
    // with no whitespace, delimiters, or trailing text after the closing `]`.
    !bytes[9..bytes.len() - 1].iter().any(|&b| {
        b == b']'
            || b.is_ascii_whitespace()
            || matches!(b, b'"' | b'\'' | b'`' | b',' | b';' | b'=' | b':')
    })
}

fn match_inline_keyword(bytes: &[u8], i: usize) -> Option<usize> {
    if prev_is_alnum(bytes, i) {
        let is_camel_boundary =
            i > 0 && bytes[i - 1].is_ascii_lowercase() && bytes[i].is_ascii_uppercase();
        if !is_camel_boundary {
            return None;
        }
    }
    const KEYWORDS: &[&[u8]] = &[
        b"client_secret",
        b"clientsecret",
        b"access_token",
        b"accesstoken",
        b"private_key",
        b"privatekey",
        b"secret_key",
        b"secretkey",
        b"auth_token",
        b"authtoken",
        b"passphrase",
        b"password",
        b"api_key",
        b"apikey",
        b"passwd",
        b"secret",
        b"token",
        b"auth",
        b"pwd",
    ];
    for kw in KEYWORDS {
        if i + kw.len() <= bytes.len() && bytes[i..i + kw.len()].eq_ignore_ascii_case(kw) {
            return Some(kw.len());
        }
    }
    None
}

fn scan_unquoted_value_end(bytes: &[u8], val_start: usize) -> usize {
    let mut v_end = val_start;
    while v_end < bytes.len() {
        let b = bytes[v_end];
        if b.is_ascii_whitespace() || matches!(b, b'"' | b'\'' | b'`' | b',' | b';') {
            break;
        }
        v_end += 1;
    }
    v_end
}

fn redact_inline_assignments(input: &str, count: &mut usize) -> String {
    let bytes = input.as_bytes();
    let mut out = String::with_capacity(input.len());
    let mut i = 0;
    let mut last = 0;

    while i < bytes.len() {
        if let Some(kw_len) = match_inline_keyword(bytes, i) {
            let mut p = i + kw_len;
            while p < bytes.len() && matches!(bytes[p], b' ' | b'\t') {
                p += 1;
            }
            if p < bytes.len() && matches!(bytes[p], b':' | b'=') {
                p += 1;
                while p < bytes.len() && matches!(bytes[p], b' ' | b'\t') {
                    p += 1;
                }
                if p < bytes.len() {
                    let quote = match bytes[p] {
                        b'"' | b'\'' => Some(bytes[p]),
                        _ => None,
                    };
                    let val_bounds = if let Some(q) = quote {
                        let val_start = p + 1;
                        let mut q_end = val_start;
                        while q_end < bytes.len()
                            && bytes[q_end] != q
                            && !matches!(bytes[q_end], b'\r' | b'\n')
                        {
                            q_end += 1;
                        }
                        if q_end < bytes.len() && bytes[q_end] == q {
                            if q_end > val_start {
                                Some((val_start, q_end, q_end + 1))
                            } else {
                                // Empty quoted literal like password=""
                                None
                            }
                        } else {
                            // Unclosed quote: fall back to scanning unquoted delimiter span
                            // so truncated secrets cannot leak.
                            let v_end = scan_unquoted_value_end(bytes, val_start);
                            if v_end > val_start {
                                Some((val_start, v_end, v_end))
                            } else {
                                None
                            }
                        }
                    } else {
                        let val_start = p;
                        let v_end = scan_unquoted_value_end(bytes, val_start);
                        if v_end > val_start {
                            Some((val_start, v_end, v_end))
                        } else {
                            None
                        }
                    };

                    if let Some((val_start, val_end, match_end)) = val_bounds {
                        let val_slice = &input[val_start..val_end];
                        if is_redacted_marker_only(val_slice) {
                            i = match_end;
                            continue;
                        }
                        out.push_str(&input[last..i]);
                        out.push_str(&input[i..i + kw_len]);
                        out.push_str("=[REDACTED]");
                        *count += 1;
                        i = match_end;
                        last = match_end;
                        continue;
                    }
                }
            }
        }

        let ch_len = input[i..].chars().next().map(|c| c.len_utf8()).unwrap_or(1);
        i += ch_len;
    }

    out.push_str(&input[last..]);
    out
}

/// Redact sensitive credential patterns from a string.
pub fn redact_sensitive_string(input: &str) -> RedactionResult<String> {
    let mut count = 0usize;
    let mut sanitized = redact_pem_private_keys(input, &mut count);
    sanitized = redact_prefixed_keys(&sanitized, &mut count);
    sanitized = redact_jwts_and_aws(&sanitized, &mut count);
    sanitized = redact_auth_headers(&sanitized, &mut count);
    sanitized = redact_inline_assignments(&sanitized, &mut count);

    RedactionResult {
        sanitized,
        redacted_count: count,
    }
}

/// Deep recursive redaction of arbitrary `serde_json::Value` structures.
pub fn redact_value(value: &Value) -> RedactionResult<Value> {
    let mut total_redacted = 0usize;
    let sanitized = traverse_value(value, &mut total_redacted);
    RedactionResult {
        sanitized,
        redacted_count: total_redacted,
    }
}

fn traverse_value(value: &Value, total_redacted: &mut usize) -> Value {
    match value {
        Value::Null | Value::Bool(_) | Value::Number(_) => value.clone(),
        Value::String(s) => {
            let res = redact_sensitive_string(s);
            *total_redacted += res.redacted_count;
            Value::String(res.sanitized)
        }
        Value::Array(items) => Value::Array(
            items
                .iter()
                .map(|item| traverse_value(item, total_redacted))
                .collect(),
        ),
        Value::Object(map) => {
            let mut sanitized_obj = Map::with_capacity(map.len());
            for (k, v) in map {
                if is_sensitive_key(k) {
                    sanitized_obj.insert(k.clone(), redact_under_sensitive_key(v, total_redacted));
                } else {
                    sanitized_obj.insert(k.clone(), traverse_value(v, total_redacted));
                }
            }
            Value::Object(sanitized_obj)
        }
    }
}

fn redact_under_sensitive_key(v: &Value, total_redacted: &mut usize) -> Value {
    match v {
        Value::String(_) | Value::Number(_) | Value::Bool(_) | Value::Null => {
            *total_redacted += 1;
            Value::String(REDACTED_MARKER.to_string())
        }
        Value::Object(_) => traverse_value(v, total_redacted),
        Value::Array(items) => Value::Array(
            items
                .iter()
                .map(|item| redact_under_sensitive_key(item, total_redacted))
                .collect(),
        ),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn detects_sensitive_keys_case_insensitively() {
        assert!(is_sensitive_key("password"));
        assert!(is_sensitive_key("PASSWORD"));
        assert!(is_sensitive_key("apiKey"));
        assert!(is_sensitive_key("api_key"));
        assert!(is_sensitive_key("clientSecret"));
        assert!(is_sensitive_key("accessToken"));
        assert!(is_sensitive_key("private_key"));
        assert!(is_sensitive_key("daemon_token"));
        assert!(!is_sensitive_key("normalField"));
        assert!(!is_sensitive_key("token_count"));
        assert!(!is_sensitive_key("author"));
    }

    #[test]
    fn redacts_api_keys_from_strings() {
        let input = "OpenAI: sk-proj-1234567890abcdef12345678, Claude: sk-ant-api03-abcdef1234567890123456, Generic: key-abcdef1234567890";
        let res = redact_sensitive_string(input);
        assert!(!res.sanitized.contains("sk-proj-"));
        assert!(!res.sanitized.contains("sk-ant-"));
        assert!(!res.sanitized.contains("key-abcdef"));
        assert!(res.sanitized.contains(REDACTED_MARKER));
        assert_eq!(res.redacted_count, 3);
    }

    #[test]
    fn does_not_mangle_ordinary_hyphenated_identifiers() {
        let input = "task-0123456789abcdef0123 monkey-0123456789abcdef";
        let res = redact_sensitive_string(input);
        assert_eq!(res.sanitized, input);
        assert_eq!(res.redacted_count, 0);
    }

    #[test]
    fn redacts_bearer_basic_jwt_and_aws_tokens() {
        let jwt = "eyJhbGciOiJIUzI1NiIsInR5cCI6IkpXVCJ9.eyJzdWIiOiIxMjM0NTY3ODkwIiwibmFtZSI6IkpvaG4ifQ.SflKxwRJSMeKKF2QT4fwpMeJf36POk6yJV_adQssw5c";
        let input = format!(
            "Authorization: Bearer my_secret_token_1234567890\nProxy: Basic dXNlcjpwYXNzd29yZDEyMzQ=\nToken: {jwt}\nAWS: AKIAIOSFODNN7EXAMPLE"
        );
        let res = redact_sensitive_string(&input);
        assert!(!res.sanitized.contains("my_secret_token"));
        assert!(!res.sanitized.contains("dXNlcjpwYXNzd29yZDEyMzQ="));
        assert!(!res.sanitized.contains(jwt));
        assert!(!res.sanitized.contains("AKIAIOSFODNN7EXAMPLE"));
        assert!(res.sanitized.contains("Bearer [REDACTED]"));
        assert!(res.sanitized.contains("Basic [REDACTED]"));
        assert!(res.sanitized.contains("[REDACTED_JWT]"));
        assert!(res.sanitized.contains("[REDACTED_AWS_KEY]"));
        assert!(res.redacted_count >= 4);
    }

    #[test]
    fn redacts_pem_private_keys() {
        let pem = "-----BEGIN RSA PRIVATE KEY-----\nMIIEowIBAAKCAQEA0Y1+...\n-----END RSA PRIVATE KEY-----";
        let input = format!("Server config: {pem}\nRunning nominal.");
        let res = redact_sensitive_string(&input);
        assert!(!res.sanitized.contains("MIIEowIBAAKCAQEA0Y1+"));
        assert!(res.sanitized.contains("[REDACTED_PRIVATE_KEY]"));
        assert_eq!(res.redacted_count, 1);
    }

    #[test]
    fn redacts_inline_credentials_and_skips_already_redacted() {
        let input = "password=MySecretPassword123; api_key=\"secretKey999\"; secret_key=TopSecretKey; private_key=PrivVal; token='[REDACTED]'";
        let res = redact_sensitive_string(input);
        assert!(!res.sanitized.contains("MySecretPassword123"));
        assert!(!res.sanitized.contains("secretKey999"));
        assert!(!res.sanitized.contains("TopSecretKey"));
        assert!(!res.sanitized.contains("PrivVal"));
        assert!(res.sanitized.contains("password=[REDACTED]"));
        assert!(res.sanitized.contains("api_key=[REDACTED]"));
        assert!(res.sanitized.contains("secret_key=[REDACTED]"));
        assert!(res.sanitized.contains("private_key=[REDACTED]"));
        assert_eq!(res.redacted_count, 4);
    }

    #[test]
    fn deeply_redacts_nested_json_without_touching_safe_fields() {
        let payload = serde_json::json!({
            "tool": "model_inference",
            "params": {
                "apiKey": "sk-proj-supersecretkey12345678901234",
                "model": "qwen2.5-coder",
                "headers": {
                    "Authorization": "Bearer auth_secret_token_123456789",
                    "X-Custom-Auth": "Bearer auth_secret_token_123456789"
                }
            },
            "credentials": {
                "password": "plainPassword123!",
                "secretKey": "topsecret"
            },
            "items": [
                { "token": "key-9876543210123456" },
                { "name": "safe_item", "count": 42 }
            ]
        });

        let res = redact_value(&payload);
        assert_eq!(res.sanitized["params"]["apiKey"], REDACTED_MARKER);
        assert_eq!(res.sanitized["params"]["model"], "qwen2.5-coder");
        assert_eq!(
            res.sanitized["params"]["headers"]["Authorization"],
            REDACTED_MARKER
        );
        assert_eq!(
            res.sanitized["params"]["headers"]["X-Custom-Auth"],
            "Bearer [REDACTED]"
        );
        assert_eq!(res.sanitized["credentials"]["password"], REDACTED_MARKER);
        assert_eq!(res.sanitized["credentials"]["secretKey"], REDACTED_MARKER);
        assert_eq!(res.sanitized["items"][0]["token"], REDACTED_MARKER);
        assert_eq!(res.sanitized["items"][1]["name"], "safe_item");
        assert_eq!(res.sanitized["items"][1]["count"], 42);
        assert!(res.redacted_count >= 5);
    }

    #[test]
    fn redacts_unclosed_quotes_camelcase_and_trailing_bypass_attempts() {
        let unclosed = "truncated log: password=\"UnclosedSecret123; api_key='HalfQuotedKey99";
        let res1 = redact_sensitive_string(unclosed);
        assert!(!res1.sanitized.contains("UnclosedSecret123"));
        assert!(!res1.sanitized.contains("HalfQuotedKey99"));
        assert_eq!(
            res1.sanitized,
            "truncated log: password=[REDACTED]; api_key=[REDACTED]"
        );

        let bypass = "password=\"[REDACTED] real_secret=hunter2\" token=[REDACTED]_leak_xyz ok_token='[REDACTED]' oauth=enabled";
        let res2 = redact_sensitive_string(bypass);
        assert!(!res2.sanitized.contains("hunter2"));
        assert!(!res2.sanitized.contains("_leak_xyz"));
        assert!(res2.sanitized.contains("password=[REDACTED]"));
        assert!(res2.sanitized.contains("token=[REDACTED]"));
        assert!(res2.sanitized.contains("ok_token='[REDACTED]'"));
        assert!(res2.sanitized.contains("oauth=enabled"));

        let camel = "dbPassword=CamelSecret1 myToken=CamelTok2";
        let res3 = redact_sensitive_string(camel);
        assert!(!res3.sanitized.contains("CamelSecret1"));
        assert!(!res3.sanitized.contains("CamelTok2"));
        assert_eq!(res3.sanitized, "dbPassword=[REDACTED] myToken=[REDACTED]");
    }

    #[test]
    fn redacts_full_scalar_under_sensitive_key_even_when_inline_pattern_matches() {
        let payload = serde_json::json!({
            "password": "Real! token=abc",
            "credentials": {
                "api_key": "prefix_secret Bearer tok_1234567890",
                "authorization": "CustomRawSecret password=foo"
            }
        });
        let res = redact_value(&payload);
        assert_eq!(res.sanitized["password"], REDACTED_MARKER);
        assert_eq!(res.sanitized["credentials"]["api_key"], REDACTED_MARKER);
        assert_eq!(
            res.sanitized["credentials"]["authorization"],
            REDACTED_MARKER
        );
    }
}
