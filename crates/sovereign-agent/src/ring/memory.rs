use crate::ring::roots::RingRoots;
use crate::ring::store::RingStore;
use crate::ring::types::{ContactRow, MemoryItem, ProfileEntry, RingError, RingResult};
use std::cmp::Reverse;
use std::collections::HashSet;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ContactMatch {
    pub contact: ContactRow,
    pub score: u8,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ContactResolution {
    Zero,
    One(ContactRow),
    Ambiguous(Vec<ContactRow>),
}

/// Validate strict ASCII email syntax and check lowercased domain against `allowed_domains`.
pub fn validate_contact_email(email: &str, allowed_domains: &[String]) -> RingResult<String> {
    let trimmed = email.trim();
    if trimmed.is_empty() || !trimmed.is_ascii() {
        return Err(RingError::invalid_input(
            "contact email must be non-empty ASCII",
        ));
    }
    if trimmed
        .bytes()
        .any(|b| b.is_ascii_control() || b.is_ascii_whitespace())
    {
        return Err(RingError::invalid_input(
            "contact email must not contain whitespace or control characters",
        ));
    }
    let parts: Vec<&str> = trimmed.split('@').collect();
    if parts.len() != 2 || parts[0].is_empty() || parts[1].is_empty() {
        return Err(RingError::invalid_input(format!(
            "invalid email address '{trimmed}'"
        )));
    }
    let domain = parts[1].to_ascii_lowercase();
    if !domain.contains('.') || domain.starts_with('.') || domain.ends_with('.') {
        return Err(RingError::invalid_input(format!(
            "invalid email domain '{domain}'"
        )));
    }
    if !allowed_domains
        .iter()
        .any(|d| d.trim().eq_ignore_ascii_case(&domain))
    {
        return Err(RingError::invalid_input(format!(
            "email domain '{domain}' is not in allowed_recipient_domains"
        )));
    }
    Ok(trimmed.to_ascii_lowercase())
}

pub fn lookup_contacts(
    store: &RingStore,
    user_id: &str,
    query: &str,
    limit: usize,
) -> RingResult<Vec<ContactMatch>> {
    let all = store.list_contacts(user_id)?;
    let q_raw = query.trim().to_ascii_lowercase();
    if q_raw.is_empty() {
        return Ok(all
            .into_iter()
            .take(limit)
            .map(|contact| ContactMatch { contact, score: 1 })
            .collect());
    }

    let q_words: Vec<&str> = q_raw
        .split(|c: char| !c.is_ascii_alphanumeric() && c != '@' && c != '.')
        .filter(|w| !w.is_empty() && !matches!(*w, "my" | "the" | "a" | "an" | "our"))
        .collect();
    let q_clean = if q_words.is_empty() {
        q_raw.clone()
    } else {
        q_words.join(" ")
    };

    let mut matches = Vec::new();
    for contact in all {
        let score = score_contact(&contact, &q_raw, &q_clean, &q_words);
        if score > 0 {
            matches.push(ContactMatch { contact, score });
        }
    }
    matches.sort_by(|a, b| {
        b.score
            .cmp(&a.score)
            .then_with(|| b.contact.use_count.cmp(&a.contact.use_count))
            .then_with(|| a.contact.id.cmp(&b.contact.id))
    });
    matches.truncate(limit);
    Ok(matches)
}

pub fn resolve_contact_words(
    store: &RingStore,
    user_id: &str,
    words: &str,
) -> RingResult<ContactResolution> {
    let matches = lookup_contacts(store, user_id, words, 10)?;
    let Some(first) = matches.first() else {
        return Ok(ContactResolution::Zero);
    };
    let top_score = first.score;
    let tied: Vec<ContactRow> = matches
        .into_iter()
        .take_while(|m| m.score == top_score)
        .map(|m| m.contact)
        .collect();
    if tied.len() > 1 {
        Ok(ContactResolution::Ambiguous(tied))
    } else {
        Ok(ContactResolution::One(tied.into_iter().next().unwrap()))
    }
}

fn score_contact(c: &ContactRow, q_raw: &str, q_clean: &str, q_words: &[&str]) -> u8 {
    let email = c.email.to_ascii_lowercase();
    let name = c.name.to_ascii_lowercase();
    let role = c.role.to_ascii_lowercase();
    let aliases: Vec<String> = c
        .aliases
        .split(',')
        .map(|a| a.trim().to_ascii_lowercase())
        .filter(|a| !a.is_empty())
        .collect();

    if email == q_raw || email == q_clean {
        return 100;
    }
    if !role.is_empty() && (role == q_raw || role == q_clean) {
        return 90;
    }
    if name == q_raw || name == q_clean || aliases.iter().any(|a| a == q_raw || a == q_clean) {
        return 85;
    }
    if name.contains(q_clean)
        || (!role.is_empty() && role.contains(q_clean))
        || email.contains(q_clean)
        || aliases.iter().any(|a| a.contains(q_clean))
    {
        return 70;
    }

    if q_words.is_empty() {
        return 0;
    }
    let hay = format!("{name} {role} {email} {}", aliases.join(" "));
    let hay_words: Vec<&str> = hay
        .split(|ch: char| !ch.is_ascii_alphanumeric() && ch != '@' && ch != '.')
        .filter(|w| !w.is_empty())
        .collect();
    let hits = q_words
        .iter()
        .filter(|qw| hay_words.iter().any(|hw| hw == *qw || hw.starts_with(*qw)))
        .count();
    if hits == 0 {
        0
    } else if hits == q_words.len() {
        60
    } else {
        20 + (hits.min(30) as u8)
    }
}

#[allow(clippy::too_many_arguments)]
pub fn create_contact(
    store: &RingStore,
    user_id: &str,
    name: &str,
    email: &str,
    role: &str,
    aliases: &str,
    source: &str,
    allowed_domains: &[String],
) -> RingResult<i64> {
    if name.trim().is_empty() {
        return Err(RingError::invalid_input("contact name must not be empty"));
    }
    let norm_email = validate_contact_email(email, allowed_domains)?;
    store.upsert_contact(user_id, name, &norm_email, role, aliases, source)
}

pub fn list_contacts(
    store: &RingStore,
    user_id: &str,
    query: Option<&str>,
) -> RingResult<Vec<ContactRow>> {
    match query.map(str::trim).filter(|q| !q.is_empty()) {
        Some(q) => Ok(lookup_contacts(store, user_id, q, 100)?
            .into_iter()
            .map(|m| m.contact)
            .collect()),
        None => store.list_contacts(user_id),
    }
}

pub fn delete_contact(store: &RingStore, user_id: &str, id: i64) -> RingResult<bool> {
    store.delete_contact(user_id, id)
}

pub fn upsert_memory(
    store: &RingStore,
    user_id: &str,
    kind: &str,
    key: &str,
    value: &str,
    source_run_id: Option<&str>,
) -> RingResult<i64> {
    upsert_memory_with_taint(store, user_id, kind, key, value, source_run_id, false)
}

pub fn upsert_memory_with_taint(
    store: &RingStore,
    user_id: &str,
    kind: &str,
    key: &str,
    value: &str,
    source_run_id: Option<&str>,
    tainted: bool,
) -> RingResult<i64> {
    if !matches!(kind, "fact" | "project_folder" | "preference") {
        return Err(RingError::invalid_input(format!(
            "invalid memory kind '{kind}'"
        )));
    }
    if key.trim().is_empty() || value.trim().is_empty() {
        return Err(RingError::invalid_input(
            "memory key and value must be non-empty",
        ));
    }
    store.upsert_memory_with_taint(
        user_id,
        kind,
        key.trim(),
        value.trim(),
        source_run_id,
        tainted,
    )
}

pub fn list_memory(store: &RingStore, user_id: &str) -> RingResult<Vec<MemoryItem>> {
    store.list_memory_items(user_id)
}

pub fn delete_memory(store: &RingStore, user_id: &str, id: i64) -> RingResult<bool> {
    store.delete_memory_item(user_id, id)
}

const STOP_WORDS: &[&str] = &[
    "a", "an", "and", "are", "as", "at", "be", "but", "by", "for", "from", "had", "has", "have",
    "he", "her", "his", "i", "in", "into", "is", "it", "its", "me", "my", "no", "not", "of", "on",
    "or", "our", "out", "she", "so", "that", "the", "their", "them", "then", "there", "these",
    "they", "this", "to", "too", "up", "us", "was", "we", "were", "what", "when", "where", "which",
    "who", "will", "with", "you", "your",
];

/// Extract lowercased non-stopword alphanumeric tokens for memory overlap scoring.
fn content_words(text: &str) -> HashSet<String> {
    text.to_ascii_lowercase()
        .split(|c: char| !c.is_alphanumeric())
        .filter(|w| w.len() >= 2 && !STOP_WORDS.contains(w))
        .map(str::to_owned)
        .collect()
}

/// Rank stored `ring_memory` rows by prompt word overlap (ties broken by `updated_at DESC`) and
/// return up to `limit` rows as `(kind, key, value)`.
pub fn retrieve_top_memory_rows(
    store: &RingStore,
    user_id: &str,
    prompt: &str,
    limit: usize,
) -> RingResult<Vec<(String, String, String)>> {
    if limit == 0 {
        return Ok(Vec::new());
    }
    let rows = store.list_memory_rows_with_taint(user_id, 200)?;
    if rows.is_empty() {
        return Ok(Vec::new());
    }
    let prompt_words = content_words(prompt);
    if prompt_words.is_empty() {
        return Ok(Vec::new());
    }
    let mut ranked: Vec<(usize, usize, (String, String, String))> = rows
        .into_iter()
        .enumerate()
        .filter(|(_, (_, _, _, tainted))| !*tainted)
        .filter_map(|(idx, (kind, key, value, _))| {
            let mut row_words = content_words(&key);
            row_words.extend(content_words(&value));
            let overlap = prompt_words.intersection(&row_words).count();
            (overlap > 0).then_some((overlap, idx, (kind, key, value)))
        })
        .collect();
    ranked.sort_by_key(|(overlap, idx, _)| (Reverse(*overlap), *idx));
    Ok(ranked
        .into_iter()
        .take(limit)
        .map(|(_, _, row)| row)
        .collect())
}

/// Format retrieved memory rows cleanly for system message injection.
pub fn format_memory_prompt_section(rows: &[(String, String, String)]) -> String {
    let mut out = String::new();
    for (kind, key, value) in rows {
        out.push_str(&format!("- [{kind}] {key}: {value}\n"));
    }
    out
}

/// Find the highest-overlap `project_folder` VPath default matching the prompt under configured roots.
pub fn matching_project_folder_dest(
    rows: &[(String, String, String)],
    prompt: &str,
    roots: &RingRoots,
) -> Option<String> {
    let prompt_words = content_words(prompt);
    if prompt_words.is_empty() {
        return None;
    }
    let mut best: Option<(usize, usize, String)> = None;
    for (idx, (kind, key, value)) in rows.iter().enumerate() {
        if kind != "project_folder" {
            continue;
        }
        let Ok(vp) = roots.parse(value) else {
            continue;
        };
        let mut row_words = content_words(key);
        row_words.extend(content_words(value));
        let overlap = prompt_words.intersection(&row_words).count();
        if overlap == 0 {
            continue;
        }
        let replace = match &best {
            None => true,
            Some((best_ov, best_idx, _)) => {
                (overlap, Reverse(idx)) > (*best_ov, Reverse(*best_idx))
            }
        };
        if replace {
            best = Some((overlap, idx, vp.as_str().to_owned()));
        }
    }
    best.map(|(_, _, dest)| dest)
}

/// Rank untainted adaptive user profile entries (`style`, `preference`, `workflow`, `reaction`)
/// by prompt overlap + confidence (`C5-09`: profile rows NEVER populate pin paths or recipients).
pub fn retrieve_top_profile_rows(
    store: &RingStore,
    user_id: &str,
    prompt: &str,
    limit: usize,
) -> RingResult<Vec<ProfileEntry>> {
    if limit == 0 {
        return Ok(Vec::new());
    }
    let all = store.list_profile(user_id, false)?;
    if all.is_empty() {
        return Ok(Vec::new());
    }
    let prompt_words = content_words(prompt);
    let mut scored: Vec<(usize, u32, usize, ProfileEntry)> = all
        .into_iter()
        .enumerate()
        .filter(|(_, e)| !e.tainted)
        .filter_map(|(idx, e)| {
            let mut entry_words = content_words(&e.key);
            entry_words.extend(content_words(&e.value));
            let overlap = if prompt_words.is_empty() {
                0
            } else {
                prompt_words.intersection(&entry_words).count()
            };
            // Always surface high-confidence style/preference entries even when query words differ.
            if overlap == 0 && e.category != "style" && e.confidence < 0.7 {
                return None;
            }
            let conf_q = (e.confidence.clamp(0.0, 1.0) * 1000.0) as u32;
            Some((overlap, conf_q, idx, e))
        })
        .collect();
    scored.sort_by_key(|(ov, conf, idx, _)| (Reverse(*ov), Reverse(*conf), *idx));
    Ok(scored
        .into_iter()
        .take(limit)
        .map(|(_, _, _, e)| e)
        .collect())
}

pub fn format_profile_prompt_section(entries: &[ProfileEntry]) -> String {
    let mut out = String::new();
    for e in entries {
        out.push_str(&format!("- [{}] {}: {}\n", e.category, e.key, e.value));
    }
    out
}

/// Record a user reaction/style preference strictly when the source run has no content taint.
#[allow(clippy::too_many_arguments)]
pub fn record_untainted_profile_signal(
    store: &RingStore,
    user_id: &str,
    category: &str,
    key: &str,
    value: &str,
    run_id: &str,
    confidence: f64,
    has_content_taint: bool,
) -> RingResult<Option<ProfileEntry>> {
    if has_content_taint {
        return Ok(None);
    }
    let entry = store.upsert_profile(user_id, category, key, value, run_id, confidence, false)?;
    Ok(Some(entry))
}
