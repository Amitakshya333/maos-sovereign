use crate::ring::mail::{is_wrapped_evidence, wrap_email_context_value, wrap_evidence};
use crate::ring::tools::find_tool;
use crate::ring::types::{AgentReport, Effect, RingBotPersona};
use serde_json::Value;
use sovereign_types::ChatMessage;
use std::collections::BTreeMap;
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::Arc;

pub const MAX_DELEGATIONS_PER_RUN: usize = 3;
pub const MAX_COWORKER_REPLIES: usize = 2;
pub const CHILD_MAX_STEPS: usize = 4;
pub const CHILD_WALL_CLOCK_SECS: u64 = 120;
pub const DEFAULT_MAX_DELEGATION_DEPTH: usize = 2;
pub const DEFAULT_DELEGATION_MAX_TOKENS: u32 = 3000;
pub const REPORT_BUDGET_RESERVE: u32 = 256;
pub const MIN_CHILD_CALL_BUDGET: u32 = 256;

/// Bots eligible for `ask_agent` tool-backed delegation (excludes `lead` and bots without `ring_tools`).
pub fn eligible_delegation_bots(personas: &[RingBotPersona]) -> Vec<String> {
    personas
        .iter()
        .filter(|b| b.id != "lead" && !b.ring_tools.is_empty())
        .map(|b| b.id.clone())
        .collect()
}

/// Bots eligible for `@mention` conversation and prose-only delegation (excludes `lead` only).
/// Tool-less personas remain prose-only because [`child_tool_catalogue`] returns an empty list.
pub fn eligible_mention_bots(personas: &[RingBotPersona]) -> Vec<String> {
    personas
        .iter()
        .filter(|b| b.id != "lead")
        .map(|b| b.id.clone())
        .collect()
}

fn contains_phrase(lower: &str, phrase: &str) -> bool {
    let mut off = 0usize;
    while let Some(pos) = lower[off..].find(phrase) {
        let abs = off + pos;
        let end = abs + phrase.len();
        let before_ok = abs == 0
            || !lower[..abs]
                .chars()
                .next_back()
                .is_some_and(char::is_alphanumeric);
        let after_ok = end == lower.len()
            || !lower[end..]
                .chars()
                .next()
                .is_some_and(char::is_alphanumeric);
        if before_ok && after_ok {
            return true;
        }
        off = abs + phrase.len().max(1);
    }
    false
}

/// Detect plural/group conversation intent even when only one `@mention` is present.
pub fn has_group_intent(prompt: &str) -> bool {
    let lower = prompt.to_ascii_lowercase();
    [
        "each other",
        "among yourself",
        "among yourselves",
        "together",
        "discuss with",
        "debate with",
    ]
    .iter()
    .any(|p| contains_phrase(&lower, p))
}

/// Return true when a reply with no deliverable is purely an apology or refusal.
pub fn is_apology_or_refusal_only(summary: &str, has_deliverables: bool) -> bool {
    if has_deliverables {
        return false;
    }
    let lower = summary.trim().to_ascii_lowercase();
    if lower.is_empty() || lower.chars().count() > 260 {
        return false;
    }
    [
        "i cannot",
        "i can't",
        "i am unable",
        "i'm unable",
        "sorry, i can't",
        "sorry, i cannot",
        "i don't have access",
        "i do not have access",
    ]
    .iter()
    .any(|p| lower.contains(p))
}

/// Return true when a delegated task asks to save files or send external messages.
pub fn prompt_requests_write_or_send(task: &str) -> bool {
    let lower = task.to_ascii_lowercase();
    [
        "save",
        "write",
        "send",
        "email",
        "reply",
        "create file",
        "move",
        "rename",
        "delete",
        "trash",
    ]
    .iter()
    .any(|p| contains_phrase(&lower, p))
}

/// Non-retriable security, policy, approval, cancellation, and budget errors in child runs.
pub fn is_non_retriable_child_error(code: &str) -> bool {
    matches!(
        code,
        "policy_denied"
            | "pin_violation"
            | "approval_denied"
            | "approval_timeout"
            | "delegation_budget"
            | "cancelled"
    )
}

/// Format a visible note naming coworkers dropped by `MAX_COWORKER_REPLIES`.
pub fn format_skipped_mentions_note(
    dropped: &[(String, String)],
    personas: &[RingBotPersona],
) -> String {
    let names: Vec<String> = dropped
        .iter()
        .map(|(id, _)| {
            personas
                .iter()
                .find(|p| p.id == *id)
                .map(|p| p.name.clone())
                .unwrap_or_else(|| id.clone())
        })
        .collect();
    if names.len() == 1 {
        format!(
            "Note: only two coworkers can reply at once — {} was not asked.",
            names[0]
        )
    } else {
        format!(
            "Note: only two coworkers can reply at once — {} were not asked.",
            names.join(", ")
        )
    }
}

/// Filter a bot's `ring_tools` to read-only and artifact tools (never `local_write`, `send`, `meta`, or `ask_agent`).
/// Helper coworkers execute within their assigned tools rather than delegating further or self-delegating.
pub fn child_tool_catalogue(bot: &RingBotPersona, _depth: usize, _max_depth: usize) -> Vec<String> {
    let mut out = Vec::new();
    for tool in &bot.ring_tools {
        if let Some(spec) = find_tool(tool) {
            if matches!(spec.effect, Effect::Read | Effect::Artifact)
                && !out.iter().any(|t| t == tool)
            {
                out.push(tool.clone());
            }
        }
    }
    out
}

/// Deterministic token estimate used to enforce `delegation_max_tokens` (S6).
// shortcut: chars/4 estimate, switch to llama-server usage counts if AgentLlm exposes them
pub fn estimate_completion_tokens(content: &str) -> u32 {
    if content.is_empty() {
        return 0;
    }
    let chars = content.chars().count() as u32;
    chars.div_ceil(4).max(1)
}

/// Deterministic prompt-token estimate across all chat messages sent in a child model call.
pub fn estimate_messages_tokens(messages: &[ChatMessage]) -> u32 {
    messages.iter().fold(0u32, |acc, m| {
        acc.saturating_add(estimate_completion_tokens(&m.content))
    })
}

/// Shared atomic token counter for a delegated child run so pre-call clamping, retries,
/// failure events, and timeout paths all observe exact accumulated tokens.
#[derive(Clone)]
pub struct ChildBudget {
    pub limit: u32,
    spent: Arc<AtomicU32>,
}

impl ChildBudget {
    pub fn new(limit: u32) -> Self {
        Self {
            limit,
            spent: Arc::new(AtomicU32::new(0)),
        }
    }

    pub fn spent(&self) -> u32 {
        self.spent.load(Ordering::Relaxed)
    }

    pub fn remaining(&self) -> u32 {
        self.limit.saturating_sub(self.spent())
    }

    /// Compute the clamped `max_tokens` before calling the model, or `None` if budget is exhausted.
    /// Budget tracks completion tokens only per S6 (`prompt_tokens` does not shrink output allowance).
    pub fn reserve_for_call(
        &self,
        _prompt_tokens: u32,
        configured_max: u32,
        reserve: u32,
    ) -> Option<u32> {
        let rem = self.remaining();
        let min_required = if reserve > 0 {
            reserve.saturating_add(MIN_CHILD_CALL_BUDGET)
        } else {
            1
        };
        if rem < min_required {
            return None;
        }
        let available_output = rem.saturating_sub(reserve);
        if available_output == 0 {
            return None;
        }
        Some(configured_max.min(available_output))
    }

    pub fn charge(&self, prompt_tokens: u32, completion_content: &str) -> u32 {
        self.charge_with_usage(prompt_tokens, completion_content, None)
    }

    pub fn charge_with_usage(
        &self,
        _prompt_tokens: u32,
        completion_content: &str,
        usage: Option<sovereign_llm::TokenUsage>,
    ) -> u32 {
        let delta = usage
            .map(|u| u.completion_tokens)
            .filter(|&n| n > 0)
            .unwrap_or_else(|| estimate_completion_tokens(completion_content));
        let mut cur = self.spent.load(Ordering::Relaxed);
        loop {
            let next = cur.saturating_add(delta);
            match self
                .spent
                .compare_exchange_weak(cur, next, Ordering::Relaxed, Ordering::Relaxed)
            {
                Ok(_) => break,
                Err(actual) => cur = actual,
            }
        }
        delta
    }
}

/// Extract verified numeric facts ONLY from child computation/table tool results, never model prose.
pub fn extract_facts_from_child_tool_result(
    tool_name: &str,
    step_idx: usize,
    value: &Value,
    out_facts: &mut BTreeMap<String, String>,
) {
    if tool_name != "verify_calculation" {
        return;
    }
    let prefix = format!("c{}", step_idx + 1);
    for key in [
        "count",
        "sum_squares",
        "mean_square",
        "rms",
        "rounded_rms",
        "warning_threshold",
        "critical_threshold",
    ] {
        if let Some(v) = value.get(key) {
            if let Some(s) = scalar_to_fact_string(v) {
                out_facts.insert(format!("{prefix}_{key}"), s);
            }
        }
    }
}

fn scalar_to_fact_string(v: &Value) -> Option<String> {
    if let Some(n) = v.as_i64() {
        return Some(n.to_string());
    }
    if let Some(n) = v.as_u64() {
        return Some(n.to_string());
    }
    if let Some(n) = v.as_f64() {
        if n.is_finite() {
            return Some(n.to_string());
        }
    }
    None
}

/// Partial child execution outputs passed to [`budget_exceeded_report`].
pub struct BudgetExceededContext<'a> {
    pub done_summaries: &'a [String],
    pub findings: Vec<crate::ring::types::AgentFinding>,
    pub tables: Vec<String>,
    pub artifacts: Vec<String>,
    pub remaining: Vec<String>,
    pub facts: BTreeMap<String, String>,
    pub tokens_used: u32,
    pub budget: u32,
}

/// Build an empty or partial failed [`AgentReport`] on budget exhaustion or early termination.
pub fn budget_exceeded_report(ctx: BudgetExceededContext<'_>) -> AgentReport {
    let BudgetExceededContext {
        done_summaries,
        findings,
        tables,
        artifacts,
        mut remaining,
        facts,
        tokens_used,
        budget,
    } = ctx;
    remaining.push(format!(
        "delegation_budget: stopped after {tokens_used}/{budget} completion tokens"
    ));
    let summary = if done_summaries.is_empty() {
        format!("Stopped after reaching token budget ({tokens_used}/{budget}).")
    } else {
        let joined = done_summaries.join("; ");
        let clipped: String = joined.chars().take(520).collect();
        format!("{clipped} (stopped at token budget {tokens_used}/{budget})")
    };
    AgentReport {
        ok: false,
        summary,
        findings,
        tables,
        artifacts,
        remaining,
        facts,
        error: Some(crate::ring::types::AgentReportError {
            code: "delegation_budget".to_owned(),
            message: format!("sub-agent spent {tokens_used} tokens (budget {budget})"),
        }),
    }
}

/// Detect an explicit delegation prefix like `"Ask the analyst to ..."` or `"Have the doc writer ..."`.
/// Matches `^(please )?(ask|have|get|tell) (the )?<bot>( bot| agent)?\b` against loaded bot IDs/names.
pub fn match_explicit_delegation(
    prompt: &str,
    personas: &[RingBotPersona],
) -> Option<(String, String)> {
    let trimmed = prompt.trim();
    let lower = trimmed.to_ascii_lowercase();
    let mut off = 0usize;
    if let Some(after_please) = lower.strip_prefix("please ") {
        let ws = after_please.len() - after_please.trim_start().len();
        off += "please ".len() + ws;
    }
    let verb_len = ["ask ", "have ", "get ", "tell "]
        .iter()
        .find_map(|v| lower[off..].starts_with(v).then_some(v.len()))?;
    off += verb_len;
    off += lower[off..].len() - lower[off..].trim_start().len();
    if lower[off..].starts_with("the ") {
        off += "the ".len();
        off += lower[off..].len() - lower[off..].trim_start().len();
    }

    let after_prefix = &trimmed[off..];
    let after_lower = &lower[off..];
    for bot_id in eligible_delegation_bots(personas) {
        let mut aliases: Vec<String> = vec![bot_id.to_ascii_lowercase()];
        let spaced = bot_id.replace('-', " ").to_ascii_lowercase();
        if !aliases.iter().any(|a| a == &spaced) {
            aliases.push(spaced);
        }
        if let Some(p) = personas.iter().find(|p| p.id == bot_id) {
            let pname = p.name.trim().to_ascii_lowercase();
            if !pname.is_empty() && !aliases.iter().any(|a| a == &pname) {
                aliases.push(pname);
            }
        }
        aliases.sort_by_key(|a| std::cmp::Reverse(a.len()));

        for alias in aliases {
            if let Some(rest_lower) = after_lower.strip_prefix(&alias) {
                let mut rest_idx = alias.len();
                let next_char = rest_lower.chars().next();
                if next_char.is_some_and(|c| !c.is_whitespace() && c != ',' && c != ':') {
                    continue;
                }
                for suffix in [" bot", " agent"] {
                    if let Some(after_suf) = rest_lower.strip_prefix(suffix) {
                        if after_suf
                            .chars()
                            .next()
                            .is_none_or(|c| c.is_whitespace() || c == ',' || c == ':')
                        {
                            rest_idx += suffix.len();
                            break;
                        }
                    }
                }
                let after_bot = &after_prefix[rest_idx..];
                let stripped = after_bot.trim_start_matches([',', ':', ' ']);
                let task = stripped.strip_prefix("to ").unwrap_or(stripped).trim();
                if !task.is_empty() {
                    return Some((bot_id, task.to_owned()));
                }
            }
        }
    }
    None
}

/// A11 group-chat `@mention` routing parser.
/// Finds `@<bot_id>` or `@<name>` tokens at word starts (ignoring email addresses like `a@b.c`),
/// preserves appearance order, deduplicates by `bot_id`, and returns `(bot_id, clean_task)` pairs.
pub fn parse_at_mentions(prompt: &str, personas: &[RingBotPersona]) -> Vec<(String, String)> {
    let trimmed = prompt.trim();
    if trimmed.is_empty() || !trimmed.contains('@') {
        return Vec::new();
    }
    let eligible = eligible_mention_bots(personas);
    if eligible.is_empty() {
        return Vec::new();
    }

    let mut aliases: Vec<(String, String)> = Vec::new();
    for bot_id in &eligible {
        aliases.push((bot_id.to_ascii_lowercase(), bot_id.clone()));
        let underscored = bot_id.replace('-', "_").to_ascii_lowercase();
        if underscored != bot_id.to_ascii_lowercase() {
            aliases.push((underscored, bot_id.clone()));
        }
        if let Some(p) = personas.iter().find(|p| &p.id == bot_id) {
            let clean_name = p.name.trim().replace(' ', "_").to_ascii_lowercase();
            if !clean_name.is_empty() {
                aliases.push((clean_name, bot_id.clone()));
            }
            let raw_name = p.name.trim().to_ascii_lowercase();
            if !raw_name.is_empty() && !aliases.iter().any(|(a, b)| a == &raw_name && b == bot_id) {
                aliases.push((raw_name, bot_id.clone()));
            }
        }
    }
    aliases.sort_by_key(|(a, _)| std::cmp::Reverse(a.len()));

    // Lead aliases are stripped like other mentions but never populate `found`
    // (RC5: a leading "@Ring" must not route or leak into the delegated task).
    let mut lead_aliases: Vec<String> = vec!["lead".to_owned()];
    if let Some(lead) = personas.iter().find(|p| p.id == "lead") {
        let underscored = lead.name.trim().replace(' ', "_").to_ascii_lowercase();
        if !underscored.is_empty() && !lead_aliases.iter().any(|a| a == &underscored) {
            lead_aliases.push(underscored);
        }
        let raw_name = lead.name.trim().to_ascii_lowercase();
        if !raw_name.is_empty() && !lead_aliases.iter().any(|a| a == &raw_name) {
            lead_aliases.push(raw_name);
        }
        if let Some(first) = lead.name.split_whitespace().next() {
            let first_lower = first.to_ascii_lowercase();
            if !first_lower.is_empty() && !lead_aliases.iter().any(|a| a == &first_lower) {
                lead_aliases.push(first_lower);
            }
        }
    }
    lead_aliases.sort_by_key(|a| std::cmp::Reverse(a.len()));

    let bytes = trimmed.as_bytes();
    let mut found: Vec<String> = Vec::new();
    let mut cleaned_parts: Vec<(usize, usize)> = Vec::new();
    let mut i = 0usize;
    while i < bytes.len() {
        if bytes[i] == b'@' {
            let preceded_by_boundary = i == 0
                || !trimmed[..i]
                    .chars()
                    .next_back()
                    .is_some_and(char::is_alphanumeric);
            if preceded_by_boundary {
                let after_at = &trimmed[i + 1..];
                let after_lower = after_at.to_ascii_lowercase();
                if let Some((alias, bot_id)) = aliases.iter().find(|(alias, _)| {
                    after_lower.starts_with(alias.as_str())
                        && after_at[alias.len()..]
                            .chars()
                            .next()
                            .is_none_or(|c| !c.is_alphanumeric() && c != '-' && c != '_')
                }) {
                    let end = i + 1 + alias.len();
                    cleaned_parts.push((i, end));
                    if !found.iter().any(|b| b == bot_id) {
                        found.push(bot_id.clone());
                    }
                    i = end;
                    continue;
                }
                // Lead mentions ("@Ring", "@lead", ...) are stripped from the
                // task like other mentions but never count as delegation.
                if let Some(matched) = lead_aliases.iter().find(|alias| {
                    after_lower.starts_with(alias.as_str())
                        && after_at[alias.len()..]
                            .chars()
                            .next()
                            .is_none_or(|c| !c.is_alphanumeric() && c != '-' && c != '_')
                }) {
                    let end = i + 1 + matched.len();
                    cleaned_parts.push((i, end));
                    i = end;
                    continue;
                }
            }
        }
        i += trimmed[i..].chars().next().map_or(1, char::len_utf8);
    }

    if found.is_empty() {
        return Vec::new();
    }

    let mut clean_task = String::with_capacity(trimmed.len());
    let mut cursor = 0usize;
    for (start, end) in cleaned_parts {
        clean_task.push_str(&trimmed[cursor..start]);
        cursor = end;
    }
    clean_task.push_str(&trimmed[cursor..]);
    let task_str = clean_task.split_whitespace().collect::<Vec<_>>().join(" ");
    let cleaned = clean_mention_task(&task_str);
    let final_task = if cleaned.is_empty() {
        if task_str.is_empty() {
            trimmed.to_owned()
        } else {
            task_str
        }
    } else {
        cleaned
    };

    found
        .into_iter()
        .map(|bot_id| (bot_id, final_task.clone()))
        .collect()
}

/// Strip one leading whole word (case-insensitive), plus one trailing comma
/// or colon and surrounding whitespace. Returns `None` when the first word
/// does not match.
fn strip_leading_word(s: &str, words: &[&str]) -> Option<String> {
    let trimmed = s.trim_start();
    let mut parts = trimmed.splitn(2, char::is_whitespace);
    let first = parts.next().unwrap_or("");
    let core = first.trim_end_matches([',', ':']);
    if !core.is_empty() && words.iter().any(|w| core.eq_ignore_ascii_case(w)) {
        let rest = parts.next().unwrap_or("");
        let rest = rest.trim_start().trim_start_matches([',', ':']).trim_start();
        return Some(rest.to_owned());
    }
    None
}

/// Strip one leading multi-word connective phrase (case-insensitive) when it
/// ends at a word boundary.
fn strip_leading_phrase(s: &str, phrases: &[&str]) -> Option<String> {
    let trimmed = s.trim_start();
    for phrase in phrases {
        if trimmed
            .get(..phrase.len())
            .is_some_and(|head| head.eq_ignore_ascii_case(phrase))
        {
            let rest = &trimmed[phrase.len()..];
            let ends_clean = rest.is_empty()
                || rest
                    .chars()
                    .next()
                    .is_none_or(|c| !c.is_alphanumeric());
            if ends_clean {
                let rest = rest.trim_start().trim_start_matches([',', ':']).trim_start();
                return Some(rest.to_owned());
            }
        }
    }
    None
}

/// Collapse consecutive case-insensitive duplicate words anywhere in `s`.
fn collapse_consecutive_duplicates(s: &str) -> String {
    let mut out: Vec<&str> = Vec::new();
    for w in s.split_whitespace() {
        if out.last().is_some_and(|last| last.eq_ignore_ascii_case(w)) {
            continue;
        }
        out.push(w);
    }
    out.join(" ")
}

/// Clean conversational boilerplate left after `@mention` removal (RC5):
/// leading greetings, delegation connectives, doubled words, and a
/// connective-introduced leading "to ".
fn clean_mention_task(raw: &str) -> String {
    const GREETINGS: &[&str] = &["hey", "hi", "hello"];
    const CONNECTIVES: &[&str] = &[
        "give a task to",
        "assign a task to",
        "ask to",
        "tell to",
    ];
    let mut task = raw.to_owned();
    let mut saw_connective = false;
    loop {
        let mut progressed = false;
        if let Some(rest) = strip_leading_word(&task, GREETINGS) {
            task = rest;
            progressed = true;
        }
        if let Some(rest) = strip_leading_phrase(&task, CONNECTIVES) {
            task = rest;
            saw_connective = true;
            progressed = true;
        }
        if !progressed {
            break;
        }
    }
    task = collapse_consecutive_duplicates(&task);
    if saw_connective {
        if let Some(rest) = strip_leading_word(&task, &["to"]) {
            task = rest;
        }
    }
    task
}

fn is_wrapped(s: &str) -> bool {
    is_wrapped_evidence(s)
}

fn wrap_string_if_needed(v: &Value) -> Value {
    match v {
        Value::String(s) if !s.is_empty() && !is_wrapped(s) => Value::String(wrap_evidence(s)),
        other => other.clone(),
    }
}

/// Wrap untrusted delegation report fields, KB hits, and extracted table text/headers
/// with evidence markers before sending context JSON to the model, keeping raw `step_outputs`.
pub fn wrap_untrusted_context_value(val: &Value) -> Value {
    let email_wrapped = wrap_email_context_value(val);
    wrap_agent_reports_recursive(&email_wrapped)
}

fn wrap_agent_reports_recursive(val: &Value) -> Value {
    match val {
        Value::Array(items) => {
            Value::Array(items.iter().map(wrap_agent_reports_recursive).collect())
        }
        Value::Object(map) => {
            let is_agent_finding = map.contains_key("claim") && map.contains_key("source");
            let is_agent_report = map.contains_key("findings") && map.contains_key("remaining");
            let is_table_result = map.contains_key("headers")
                && (map.contains_key("preview_rows") || map.contains_key("rows"));
            let has_kb_hits = map.contains_key("hits");
            let mut out = serde_json::Map::with_capacity(map.len());
            for (k, v) in map {
                let next_v = if (is_agent_finding && (k == "claim" || k == "source"))
                    || (is_agent_report && k == "summary")
                    || (is_table_result && k == "source")
                {
                    wrap_string_if_needed(v)
                } else if has_kb_hits && k == "hits" {
                    match v {
                        Value::Array(items) => Value::Array(
                            items
                                .iter()
                                .map(|item| match item {
                                    Value::Object(hmap) => Value::Object(
                                        hmap.iter()
                                            .map(|(hk, hv)| {
                                                let wrapped_hv =
                                                    if hk == "text" || hk == "source_path" {
                                                        wrap_string_if_needed(hv)
                                                    } else {
                                                        wrap_agent_reports_recursive(hv)
                                                    };
                                                (hk.clone(), wrapped_hv)
                                            })
                                            .collect(),
                                    ),
                                    other => wrap_agent_reports_recursive(other),
                                })
                                .collect(),
                        ),
                        _ => wrap_agent_reports_recursive(v),
                    }
                } else if is_table_result && k == "headers" {
                    match v {
                        Value::Array(items) => {
                            Value::Array(items.iter().map(wrap_string_if_needed).collect())
                        }
                        _ => wrap_agent_reports_recursive(v),
                    }
                } else if is_table_result && (k == "preview_rows" || k == "rows") {
                    match v {
                        Value::Array(rows) => Value::Array(
                            rows.iter()
                                .map(|row| match row {
                                    Value::Array(cells) => Value::Array(
                                        cells.iter().map(wrap_string_if_needed).collect(),
                                    ),
                                    other => wrap_string_if_needed(other),
                                })
                                .collect(),
                        ),
                        _ => wrap_agent_reports_recursive(v),
                    }
                } else if is_agent_report && k == "remaining" {
                    match v {
                        Value::Array(items) => {
                            Value::Array(items.iter().map(wrap_string_if_needed).collect())
                        }
                        _ => wrap_agent_reports_recursive(v),
                    }
                } else if is_agent_report && k == "facts" {
                    match v {
                        Value::Object(fmap) => Value::Object(
                            fmap.iter()
                                .map(|(fk, fv)| (fk.clone(), wrap_string_if_needed(fv)))
                                .collect(),
                        ),
                        _ => wrap_agent_reports_recursive(v),
                    }
                } else if is_agent_report && k == "error" {
                    match v {
                        Value::Object(emap) => Value::Object(
                            emap.iter()
                                .map(|(ek, ev)| {
                                    let wrapped_ev = if ek == "message" {
                                        wrap_string_if_needed(ev)
                                    } else {
                                        wrap_agent_reports_recursive(ev)
                                    };
                                    (ek.clone(), wrapped_ev)
                                })
                                .collect(),
                        ),
                        Value::String(_) => wrap_string_if_needed(v),
                        _ => wrap_agent_reports_recursive(v),
                    }
                } else {
                    wrap_agent_reports_recursive(v)
                };
                out.insert(k.clone(), next_v);
            }
            Value::Object(out)
        }
        other => other.clone(),
    }
}

#[cfg(test)]
mod mention_tests {
    use super::*;

    fn persona(id: &str, name: &str) -> RingBotPersona {
        RingBotPersona {
            id: id.to_owned(),
            name: name.to_owned(),
            ring_tools: if id == "lead" {
                Vec::new()
            } else {
                vec!["read_document".to_owned()]
            },
            ..RingBotPersona::default()
        }
    }

    #[test]
    fn parse_at_mentions_matches_multi_word_display_names_with_spaces() {
        let personas = vec![
            persona("lead", "Ring Lead"),
            persona("doc-writer", "Doc Writer"),
            persona("analyst", "Analyst"),
        ];
        assert_eq!(
            parse_at_mentions("@Doc Writer draft a summary", &personas),
            vec![("doc-writer".to_owned(), "draft a summary".to_owned())]
        );
        assert_eq!(
            parse_at_mentions("ask @Analyst to write a story", &personas),
            vec![("analyst".to_owned(), "write a story".to_owned())]
        );
        assert_eq!(
            parse_at_mentions("email alice@plant.local today", &personas),
            Vec::<(String, String)>::new()
        );
    }

    #[test]
    fn council_unit_e_delegate_guardrails() {
        // C5-02: MAX_COWORKER_REPLIES stays 2; dropped coworkers are named.
        assert_eq!(MAX_COWORKER_REPLIES, 2);
        let personas = vec![
            RingBotPersona {
                id: "lead".to_owned(),
                name: "Ring".to_owned(),
                ..Default::default()
            },
            RingBotPersona {
                id: "engineer".to_owned(),
                name: "Engineer".to_owned(),
                ring_tools: vec!["list_dir".to_owned(), "write_file".to_owned()],
                ..Default::default()
            },
            RingBotPersona {
                id: "poet".to_owned(),
                name: "Poet".to_owned(),
                ring_tools: Vec::new(),
                ..Default::default()
            },
        ];
        assert_eq!(
            format_skipped_mentions_note(&[("engineer".to_owned(), "hi".to_owned())], &personas),
            "Note: only two coworkers can reply at once — Engineer was not asked."
        );

        // C5-03: group intent and apology-only helpers.
        assert!(has_group_intent("@Engineer talk to each other"));
        assert!(has_group_intent("discuss with the team together"));
        assert!(!has_group_intent("@Engineer check status"));
        assert!(is_apology_or_refusal_only(
            "Sorry, I can't access that folder.",
            false
        ));
        assert!(!is_apology_or_refusal_only(
            "Sorry, I can't access that folder.",
            true
        ));

        // C5-04: every non-retriable error code stops immediately.
        for code in [
            "policy_denied",
            "pin_violation",
            "approval_denied",
            "approval_timeout",
            "delegation_budget",
            "cancelled",
        ] {
            assert!(is_non_retriable_child_error(code), "{code}");
        }
        assert!(!is_non_retriable_child_error("invalid_input"));
        assert!(!is_non_retriable_child_error("io_error"));

        // C5-05: tool-less persona is mentionable yet stays strictly prose-only (empty catalogue).
        assert!(eligible_mention_bots(&personas).contains(&"poet".to_owned()));
        assert!(!eligible_delegation_bots(&personas).contains(&"poet".to_owned()));
        assert_eq!(
            parse_at_mentions("@Poet write a haiku", &personas),
            vec![("poet".to_owned(), "write a haiku".to_owned())]
        );
        assert!(child_tool_catalogue(&personas[2], 1, 2).is_empty());

        // C5-06: write/send tools are excluded from child catalogue, and write tasks are flagged.
        let eng_cat = child_tool_catalogue(&personas[1], 1, 2);
        assert!(!eng_cat.iter().any(|t| t == "write_file"));
        assert!(prompt_requests_write_or_send("save the report and email Bob"));
        assert!(!prompt_requests_write_or_send("summarize the report"));
    }
}
