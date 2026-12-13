use crate::ring::roots::RingRoots;
use crate::ring::store::RingStore;
use crate::ring::types::{
    now_utc_rfc3339, CaptureCandidate, CaptureTriggerContext, ContactRow, CreateMemoryV2Input,
    MemoryItem, MemoryV2WriteResult, ProfileEntry, RingError, RingResult, ThreadCheckpoint,
    ABOUT_ME_CAP_CHARS, CAPTURE_IDLE_MIN_TURNS, CAPTURE_IDLE_SECS, CAPTURE_MAX_OPS,
    CAPTURE_TURN_INTERVAL, DEFAULT_MEMORY_CAP_CHARS,
};
use crate::AgentLlm;
use serde_json::{json, Value};
use sovereign_llm::{CompletionOptions, JsonSchemaResponseFormat};
use sovereign_types::{ChatMessage, ChatRole, ModelRole};
use std::cmp::Reverse;
use std::collections::{BTreeSet, HashSet};
use tokio::sync::mpsc;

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
    retrieve_top_memory_rows_for_bot(store, user_id, None, prompt, limit)
}

/// Rank stored `ring_memory` rows scoped to `bot_id` (plus shared `bot_id IS NULL` rows)
/// by prompt word overlap (ties broken by `updated_at DESC`).
pub fn retrieve_top_memory_rows_for_bot(
    store: &RingStore,
    user_id: &str,
    bot_id: Option<&str>,
    prompt: &str,
    limit: usize,
) -> RingResult<Vec<(String, String, String)>> {
    if limit == 0 {
        return Ok(Vec::new());
    }
    let rows = store.list_memory_rows_with_taint_for_bot(user_id, bot_id, 200)?;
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

/// Build `<memory>` lines for a coworker turn: `inclusion = 'always'` first, then FTS5 + keyword
/// `relevant` matches, strictly bounded by `memory_cap_chars`.
pub fn build_memory_section_for_prompt(
    store: &RingStore,
    user_id: &str,
    bot_id: Option<&str>,
    prompt: &str,
    memory_cap_chars: usize,
) -> RingResult<String> {
    let cap = if memory_cap_chars == 0 {
        DEFAULT_MEMORY_CAP_CHARS
    } else {
        memory_cap_chars
    };

    let always_rows = store.list_always_memory(user_id, bot_id)?;
    let mut relevant_rows = store.search_relevant_memory_fts(user_id, bot_id, prompt, 16)?;
    if relevant_rows.is_empty() {
        // Keyword overlap fallback across untainted relevant entries if FTS tokenization yielded none.
        for (kind, key, value) in
            retrieve_top_memory_rows_for_bot(store, user_id, bot_id, prompt, 12)?
        {
            relevant_rows.push(MemoryItem {
                id: 0,
                bot_id: bot_id.map(str::to_owned),
                kind,
                key,
                value,
                inclusion: "relevant".to_owned(),
                expires_at: None,
                source_run_id: None,
                updated_at: String::new(),
            });
        }
    }

    let mut out = String::new();
    let mut seen: HashSet<(String, String)> = HashSet::new();
    let mut push_item = |item: &MemoryItem| {
        if !seen.insert((item.kind.clone(), item.key.clone())) {
            return;
        }
        let line = format!("- [{}] {}: {}\n", item.kind, item.key, item.value);
        if out.chars().count() + line.chars().count() <= cap {
            out.push_str(&line);
        }
    };

    for item in &always_rows {
        push_item(item);
    }
    for item in &relevant_rows {
        if item.inclusion == "always" {
            continue;
        }
        push_item(item);
    }
    Ok(out)
}

/// Reject extracted memory facts unless `quote` is a verbatim substring of one of the user's messages
/// and does not capture ephemeral tool/network errors.
pub fn verify_user_fact_quote(
    kind: &str,
    line: &str,
    quote: &str,
    user_messages: &[String],
) -> bool {
    let _ = kind;
    let line_t = line.trim();
    let quote_t = quote.trim();
    if line_t.is_empty() || quote_t.is_empty() {
        return false;
    }
    let lower_line = line_t.to_ascii_lowercase();
    if [
        "error:",
        "timed out",
        "timeout",
        "connection refused",
        "failed to",
        "not found",
        "500 internal",
    ]
    .iter()
    .any(|bad| lower_line.contains(bad))
    {
        return false;
    }
    user_messages.iter().any(|m| m.contains(quote_t))
}

/// Evaluate A9 background memory capture cadence triggers:
/// idle >= 15 min with >= 3 new turns, OR every 20 new turns, OR thread close with >= 1 new turn.
pub fn should_run_memory_capture(ctx: &CaptureTriggerContext) -> bool {
    if ctx.tainted {
        return false;
    }
    let new_turns = ctx
        .total_completed_turns
        .saturating_sub(ctx.last_capture_turn);
    if new_turns == 0 {
        return false;
    }
    (ctx.idle_secs >= CAPTURE_IDLE_SECS && new_turns >= CAPTURE_IDLE_MIN_TURNS)
        || new_turns >= CAPTURE_TURN_INTERVAL
        || ctx.closing
}

/// Execute one JSON-schema-constrained background memory capture review for a thread, enforcing:
/// - tainted runs never write memory,
/// - quote verification against `user_messages`,
/// - at most `20` ops per review (`CAPTURE_MAX_OPS`),
/// - coworker/About me character caps.
#[allow(clippy::too_many_arguments)]
pub async fn run_memory_capture(
    store: &RingStore,
    llm: &dyn AgentLlm,
    user_id: &str,
    bot_id: Option<&str>,
    thread_id: &str,
    user_messages: &[String],
    assistant_messages: &[String],
    tainted: bool,
    cap_chars: usize,
) -> RingResult<Vec<MemoryV2WriteResult>> {
    if tainted || user_messages.is_empty() {
        return Ok(Vec::new());
    }
    if let Ok(docs) = store.list_thread_docs(user_id, thread_id) {
        if docs.iter().any(|d| d.tainted) {
            return Ok(Vec::new());
        }
    }

    let schema = json!({
        "type": "object",
        "additionalProperties": false,
        "required": ["ops"],
        "properties": {
            "ops": {
                "type": "array",
                "items": {
                    "type": "object",
                    "additionalProperties": false,
                    "required": ["kind", "key", "line", "quote"],
                    "properties": {
                        "kind": {
                            "type": "string",
                            "enum": ["fact", "preference", "project_folder", "about_me"]
                        },
                        "key": { "type": "string" },
                        "line": { "type": "string" },
                        "quote": { "type": "string" },
                        "inclusion": {
                            "type": "string",
                            "enum": ["always", "relevant"]
                        }
                    }
                }
            }
        }
    });

    let mut prompt = String::from("User messages:\n");
    for (idx, m) in user_messages.iter().enumerate() {
        prompt.push_str(&format!("[U{}] {}\n", idx + 1, m.trim()));
    }
    if !assistant_messages.is_empty() {
        prompt.push_str(
            "\nAssistant replies (reference only; never quote assistant text as user facts):\n",
        );
        for (idx, a) in assistant_messages.iter().enumerate() {
            prompt.push_str(&format!("[A{}] {}\n", idx + 1, a.trim()));
        }
    }

    let opts = CompletionOptions {
        max_tokens: Some(900),
        temperature: Some(0.0),
        tools: Vec::new(),
        json_schema: Some(JsonSchemaResponseFormat {
            name: "memory_capture".to_owned(),
            strict: true,
            schema,
        }),
        timeout_ms: None,
        enable_thinking: Some(false),
        caller: Some("ring:memory_capture".to_owned()),
    };
    let messages = vec![
        ChatMessage::new(
            ChatRole::System,
            "Extract durable user/coworker memories from this conversation. Return JSON {\"ops\": [{kind, key, line, quote, inclusion?}]}. Only extract facts supported by an exact verbatim substring `quote` copied from the User messages. Skip ephemeral tasks and errors.",
        ),
        ChatMessage::new(ChatRole::User, prompt),
    ];
    let (tx, _rx) = mpsc::unbounded_channel();
    let resp = match llm
        .stream_completion(ModelRole::Reasoning, messages, opts, tx)
        .await
    {
        Ok(r) => r,
        Err(_) => return Ok(Vec::new()),
    };

    let parsed_val: Value = match serde_json::from_str(resp.content.trim()) {
        Ok(v) => v,
        Err(_) => return Ok(Vec::new()),
    };
    let Some(ops_arr) = parsed_val.get("ops").and_then(|v| v.as_array()) else {
        return Ok(Vec::new());
    };

    let mut results = Vec::new();
    for raw_op in ops_arr {
        if results.len() >= CAPTURE_MAX_OPS {
            break;
        }
        let Ok(cand) = serde_json::from_value::<CaptureCandidate>(raw_op.clone()) else {
            continue;
        };
        if !verify_user_fact_quote(&cand.kind, &cand.line, &cand.quote, user_messages) {
            continue;
        }
        let target = if cand.kind == "about_me" {
            "about_me"
        } else {
            "coworker"
        };
        let eff_kind = if target == "about_me" {
            "preference"
        } else {
            cand.kind.as_str()
        };
        let eff_cap = if target == "about_me" {
            ABOUT_ME_CAP_CHARS
        } else {
            cap_chars
        };
        let key_trimmed = cand.key.trim();
        let clean_key: String = if key_trimmed.is_empty() {
            cand.line
                .chars()
                .take(40)
                .collect::<String>()
                .trim()
                .to_owned()
        } else {
            key_trimmed.chars().take(60).collect()
        };
        match store.create_memory_v2_for_user(
            user_id,
            &CreateMemoryV2Input {
                target,
                bot_id,
                kind: eff_kind,
                key: &clean_key,
                value: cand.line.trim(),
                inclusion: cand.inclusion.as_deref().or(Some("relevant")),
                expires_at: None,
                cap_chars: eff_cap,
                source_run_id: None,
                tainted: false,
            },
        ) {
            Ok(written) => results.push(written),
            Err(e) if e.code == "memory_full" => break,
            Err(_) => continue,
        }
    }

    if !thread_id.is_empty() && !results.is_empty() {
        let _ = store.record_thread_capture(thread_id, user_messages.len(), &now_utc_rfc3339());
    }
    Ok(results)
}

/// Deterministic fallback building the 6 fixed checkpoint headings (`<= 400` each, `<= 1600` total)
/// when the local model is unavailable or produces malformed JSON (PLAN P3.3).
pub fn deterministic_checkpoint_fallback(
    turns: &[(String, String)],
    prior_compacted: &str,
    unverified_notes: &[String],
) -> ThreadCheckpoint {
    let first_goal = turns
        .first()
        .map(|(q, _)| q.trim().to_owned())
        .filter(|s| !s.is_empty())
        .or_else(|| (!prior_compacted.trim().is_empty()).then(|| prior_compacted.trim().to_owned()))
        .unwrap_or_else(|| "Ongoing thread".to_owned());

    let done_items: Vec<String> = turns
        .iter()
        .filter(|(_, a)| !a.trim().is_empty())
        .map(|(_, a)| a.trim().chars().take(120).collect::<String>())
        .rev()
        .take(3)
        .collect::<Vec<_>>()
        .into_iter()
        .rev()
        .collect();
    let done = if done_items.is_empty() {
        "None yet".to_owned()
    } else {
        done_items.join(" | ")
    };

    let open_asks = turns
        .last()
        .and_then(|(q, a)| {
            if a.trim().is_empty() || q.contains('?') {
                Some(q.trim().chars().take(240).collect::<String>())
            } else {
                None
            }
        })
        .unwrap_or_else(|| "None".to_owned());

    let mut id_tokens = BTreeSet::new();
    for (q, a) in turns {
        for raw in q.split_whitespace().chain(a.split_whitespace()) {
            let tok =
                raw.trim_matches(|c: char| matches!(c, ',' | '.' | ';' | ')' | '(' | '"' | '\''));
            let is_id = tok.contains(":/")
                || tok.contains('-')
                    && tok.chars().any(|c| c.is_ascii_digit())
                    && tok.chars().any(|c| c.is_ascii_alphabetic())
                || tok.starts_with("rr_")
                || tok.starts_with("thr_")
                || tok.starts_with("td_");
            if is_id && tok.len() >= 4 && tok.len() <= 64 {
                id_tokens.insert(tok.to_owned());
            }
        }
    }
    let identifiers = if id_tokens.is_empty() {
        "None".to_owned()
    } else {
        id_tokens.into_iter().take(8).collect::<Vec<_>>().join(", ")
    };

    let decisions = if turns.len() <= 1 {
        "None recorded".to_owned()
    } else {
        format!("{} exchange(s) completed in thread", turns.len())
    };
    let unverified = if unverified_notes.is_empty() {
        "None".to_owned()
    } else {
        unverified_notes.join("; ")
    };

    ThreadCheckpoint {
        goal: first_goal,
        decisions,
        open_asks,
        done,
        identifiers,
        unverified,
    }
}

/// Constrained checkpoint synthesis with deterministic fallback (PLAN P3.3).
pub async fn generate_thread_checkpoint(
    llm: &dyn AgentLlm,
    turns: &[(String, String)],
    prior_compacted: &str,
    unverified_notes: &[String],
) -> ThreadCheckpoint {
    let schema = json!({
        "type": "object",
        "additionalProperties": false,
        "required": ["goal", "decisions", "open_asks", "done", "identifiers", "unverified"],
        "properties": {
            "goal": { "type": "string" },
            "decisions": { "type": "string" },
            "open_asks": { "type": "string" },
            "done": { "type": "string" },
            "identifiers": { "type": "string" },
            "unverified": { "type": "string" }
        }
    });

    let mut prompt = String::new();
    if !prior_compacted.trim().is_empty() {
        prompt.push_str(&format!(
            "Prior checkpoint:\n{}\n\n",
            prior_compacted.trim()
        ));
    }
    for (idx, (q, a)) in turns.iter().enumerate() {
        prompt.push_str(&format!(
            "Turn {}: User: {} | Assistant: {}\n",
            idx + 1,
            q,
            a
        ));
    }
    if !unverified_notes.is_empty() {
        prompt.push_str(&format!(
            "Unverified notes: {}\n",
            unverified_notes.join("; ")
        ));
    }

    let opts = CompletionOptions {
        max_tokens: Some(600),
        temperature: Some(0.0),
        tools: Vec::new(),
        json_schema: Some(JsonSchemaResponseFormat {
            name: "thread_checkpoint".to_owned(),
            strict: true,
            schema,
        }),
        timeout_ms: None,
        enable_thinking: Some(false),
        caller: Some("ring:thread_checkpoint".to_owned()),
    };
    let messages = vec![
        ChatMessage::new(
            ChatRole::System,
            "Summarize the thread into the exact 6 fields (goal, decisions, open_asks, done, identifiers, unverified). Keep each under 400 characters.",
        ),
        ChatMessage::new(ChatRole::User, prompt),
    ];
    let (tx, _rx) = mpsc::unbounded_channel();
    if let Ok(resp) = llm
        .stream_completion(ModelRole::Reasoning, messages, opts, tx)
        .await
    {
        if let Ok(cp) = serde_json::from_str::<ThreadCheckpoint>(resp.content.trim()) {
            if !cp.goal.trim().is_empty() {
                return cp;
            }
        }
    }
    deterministic_checkpoint_fallback(turns, prior_compacted, unverified_notes)
}
