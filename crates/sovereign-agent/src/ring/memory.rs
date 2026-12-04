use crate::ring::store::RingStore;
use crate::ring::types::{ContactRow, MemoryItem, RingError, RingResult};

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
    store.upsert_memory(user_id, kind, key.trim(), value.trim(), source_run_id)
}

pub fn list_memory(store: &RingStore, user_id: &str) -> RingResult<Vec<MemoryItem>> {
    store.list_memory_items(user_id)
}

pub fn delete_memory(store: &RingStore, user_id: &str, id: i64) -> RingResult<bool> {
    store.delete_memory_item(user_id, id)
}
