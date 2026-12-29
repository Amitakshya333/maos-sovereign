use crate::persona::restart_or_certification_refusal;
use crate::ring::recipe::{Recipe, SlotDef};
use chrono::{Duration, Utc};
use regex::Regex;
use serde_json::Value;
use std::collections::{BTreeMap, BTreeSet};
use std::sync::OnceLock;

const PLANNER_MAX_ENUM: usize = 12;

fn contains_word_phrase(lower: &str, phrase: &str) -> bool {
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

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Route {
    Refusal(String),
    Recipe(String),
    Planner(Vec<String>),
    Chat,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum MetaControlAction {
    RunsList,
    DaemonStatus,
    RunCancel(Option<String>),
    RunResume(Option<String>),
}

/// Progressive domain tool group index (C3-N01) injected compactly into planner prompts
/// without inflating `PLANNER_MAX_ENUM = 12`.
pub fn domain_tool_group_index() -> &'static str {
    "Tool groups: files(search_files,list_dir,move_files,copy_files,rename_files,trash_files), email(email_search,email_read,email_draft,email_send), report(kb_search,company_search,series_query,facts_at,entity_history,brief_ask,compare_periods,telemetry_query,telemetry_record,extract_fields,make_docx,make_xlsx), meta(runs_list,daemon_status,run_cancel,run_resume,undo_last,memory_save,routine_create,check_back)."
}

pub fn all_coworker_tool_names() -> &'static [&'static str] {
    &[
        "company_search",
        "series_query",
        "facts_at",
        "entity_history",
        "brief_ask",
        "compare_periods",
        "check_back",
        "routine_create",
        "kb_search",
        "read_document",
        "search_files",
        "list_dir",
        "extract_fields",
        "extract_table",
        "verify_calculation",
        "make_docx",
        "make_xlsx",
        "table_to_xlsx",
    ]
}

/// Deterministic user-intent parser for Ring daemon/run self-control queries (CL-03).
pub fn detect_meta_control_intent(prompt: &str) -> Option<MetaControlAction> {
    let trimmed = prompt.trim();
    if trimmed.is_empty() {
        return None;
    }
    let lower = trimmed.to_ascii_lowercase();
    let explicit_run_id = Regex::new(r"\b(rr_[a-zA-Z0-9]+)\b")
        .ok()
        .and_then(|re| re.captures(trimmed))
        .and_then(|c| c.get(1).map(|m| m.as_str().to_owned()));

    if Regex::new(
        r"(?i)\b(?:cancel|stop|abort|kill|halt)\b.*\b(?:ring|run|task|job|agent|rr_[a-z0-9]+)\b",
    )
    .is_ok_and(|re| re.is_match(&lower))
    {
        return Some(MetaControlAction::RunCancel(explicit_run_id));
    }
    if Regex::new(
        r"(?i)\b(?:resume|continue|restart)\b.*\b(?:ring|run|task|job|interrupted|rr_[a-z0-9]+)\b",
    )
    .is_ok_and(|re| re.is_match(&lower))
    {
        return Some(MetaControlAction::RunResume(explicit_run_id));
    }
    if Regex::new(r"(?i)\b(?:list|show|what(?:'s| are)|check)\b.*\b(?:active\s+)?(?:runs?|tasks?|jobs?|threads?)\b")
        .is_ok_and(|re| re.is_match(&lower))
    {
        return Some(MetaControlAction::RunsList);
    }
    if Regex::new(r"(?i)\b(?:daemon|ring|model|llm|server)\b.*\b(?:status|health|running|roots?)\b|\bstatus\s+of\s+(?:the\s+)?(?:daemon|ring)\b")
        .is_ok_and(|re| re.is_match(&lower))
    {
        return Some(MetaControlAction::DaemonStatus);
    }
    None
}

/// Deterministic prompt router (CONTRACTS C5/C7, SECURITY S3).
pub fn route(prompt: &str, recipes: &[Recipe]) -> Route {
    if let Some(refusal) = restart_or_certification_refusal(prompt) {
        return Route::Refusal(refusal);
    }

    let mut hits: Vec<&Recipe> = recipes
        .iter()
        .filter(|r| r.valid && r.matches_prompt(prompt))
        .collect();
    hits.sort_by(|a, b| b.priority.cmp(&a.priority).then_with(|| a.id.cmp(&b.id)));

    // The flagship demo prompt runs one deterministic composite recipe instead
    // of planning (RISKS R1.11); its match block owns the 3-part shape.
    if let Some(flagship) = hits.iter().find(|r| r.id == "demo_organize_extract_email") {
        return Route::Recipe(flagship.id.clone());
    }

    // Offline-impossible external targets always plan: local steps run and the
    // executor appends a fixed cannot_do step (partial, never an external send).
    if has_external_destination(prompt) {
        let candidate_ids: Vec<String> = hits.iter().map(|r| r.id.clone()).collect();
        return Route::Planner(candidate_ids);
    }

    // Dedupe prompts run the deterministic recipe even when trash/find verbs
    // also match (F06); combinations with email still plan.
    if hits.iter().any(|r| r.id == "file_dedupe") && !prompt.to_ascii_lowercase().contains("mail") {
        return Route::Recipe("file_dedupe".to_owned());
    }

    // A self-contained weekly-report prompt runs its own recipe even when
    // file_find/email_compose also match (R04); the recipe owns search and
    // compose internally. Any other co-match (memory, extract, ...) plans.
    if hits.iter().any(|r| r.id == "weekly_report")
        && hits.iter().all(|r| {
            matches!(
                r.id.as_str(),
                "weekly_report" | "file_find" | "email_compose"
            )
        })
    {
        return Route::Recipe("weekly_report".to_owned());
    }

    if hits.is_empty() {
        if let Some(families) = loose_tool_families_for_prompt(prompt) {
            let mut cands: Vec<String> = Vec::new();
            for r in recipes {
                if r.valid
                    && families.iter().any(|f| *f == r.family)
                    && r.id == "file_find"
                    && !cands.iter().any(|id| id == &r.id)
                {
                    cands.push(r.id.clone());
                }
            }
            return Route::Planner(cands);
        }
        return Route::Chat;
    }

    let mut candidate_ids: Vec<String> = hits.iter().map(|r| r.id.clone()).collect();
    let has_email_compose = candidate_ids.iter().any(|id| id == "email_compose");
    if has_email_compose && prompt_references_local_attachment(prompt) {
        if let Some(find_recipe) = recipes.iter().find(|r| r.valid && r.id == "file_find") {
            if !candidate_ids.iter().any(|id| id == &find_recipe.id) {
                candidate_ids.insert(0, find_recipe.id.clone());
            }
        }
        return Route::Planner(candidate_ids);
    }

    // Check for action-joining conjunction followed by a recipe verb even when
    // multiple recipes already matched (e.g. `email_summarize` false-positive on
    // "Find files ... and email bob@...").
    let second_clause_recipes = conjunction_second_clause_recipes(prompt, recipes);
    for rid in &second_clause_recipes {
        if !candidate_ids.iter().any(|existing| existing == rid) {
            candidate_ids.push(rid.clone());
        }
    }

    if hits.len() >= 2
        || !second_clause_recipes.is_empty()
        || (hits.iter().any(|r| r.id == "remember") && has_compound_remember_clauses(prompt))
    {
        return Route::Planner(candidate_ids);
    }

    if hits.len() == 1 && hits[0].id == "what_changed" {
        if let Ok(sum_re) =
            Regex::new(r"(?i)\b(summarize|summarise|summary|bullets?|3-bullet|review)\b")
        {
            if sum_re.is_match(prompt) {
                return Route::Planner(vec!["what_changed".to_owned()]);
            }
        }
    }

    if hits.len() == 1
        && takes_single_vpath_dir_root(hits[0])
        && prompt_references_multiple_virtual_roots(prompt)
    {
        return Route::Planner(vec![hits[0].id.clone()]);
    }

    Route::Recipe(hits[0].id.clone())
}

fn takes_single_vpath_dir_root(recipe: &Recipe) -> bool {
    let mut path_slots = recipe
        .slots
        .values()
        .filter(|slot| matches!(slot.slot_type.as_str(), "vpath_dir" | "vpath_file"));
    matches!(path_slots.next(), Some(slot) if slot.slot_type == "vpath_dir")
        && path_slots.next().is_none()
}

fn prompt_references_multiple_virtual_roots(prompt: &str) -> bool {
    static ROOT_RE: OnceLock<Regex> = OnceLock::new();
    ROOT_RE
        .get_or_init(|| {
            Regex::new(r"(?i)\b(downloads|documents|desktop|workspace):/")
                .expect("valid virtual-root regex")
        })
        .captures_iter(prompt)
        .filter_map(|capture| capture.get(1))
        .map(|root| root.as_str().to_ascii_lowercase())
        .collect::<BTreeSet<_>>()
        .len()
        >= 2
}

/// Raw tools belonging to each recipe family (CONTRACTS C6.3 / WORKPACKAGES RING-12).
pub fn family_tools(family: &str) -> &'static [&'static str] {
    match family {
        "files" => &[
            "search_files",
            "list_dir",
            "make_dir",
            "copy_files",
            "move_files",
            "rename_files",
            "trash_files",
            "undo_last",
            "read_document",
        ],
        "email" => &[
            "email_search",
            "email_read",
            "contacts_lookup",
            "email_draft",
            "email_send",
        ],
        "extract" | "report" | "company" => &[
            "search_files",
            "read_document",
            "read_note",
            "extract_fields",
            "make_docx",
            "make_xlsx",
            "extract_table",
            "verify_calculation",
            "kb_search",
            "company_search",
            "series_query",
            "facts_at",
            "entity_history",
            "brief_ask",
            "compare_periods",
            "telemetry_query",
            "telemetry_record",
            "make_pptx",
        ],
        "agents" => &[
            "ask_agent",
            "read_document",
            "read_note",
            "search_files",
            "kb_search",
        ],
        "meta" => &[
            "runs_list",
            "daemon_status",
            "run_cancel",
            "run_resume",
            "undo_last",
            "notify_user",
            "memory_save",
        ],
        _ => &["search_files", "read_document", "kb_search"],
    }
}

fn collect_candidate_families<'a>(
    prompt: &str,
    candidate_recipes: &[String],
    recipes: &'a [Recipe],
    extra_families: &[&'a str],
) -> Vec<&'a str> {
    let mut families: Vec<&str> = Vec::new();
    for cid in candidate_recipes {
        if let Some(r) = recipes.iter().find(|r| r.valid && &r.id == cid) {
            if !families.contains(&r.family.as_str()) {
                families.push(r.family.as_str());
            }
        }
    }
    for fam in extra_families {
        if !families.contains(fam) {
            families.push(*fam);
        }
    }
    if let Some(inferred) = loose_tool_families_for_prompt(prompt) {
        for fam in inferred {
            if !families.contains(&fam) {
                families.push(fam);
            }
        }
    }
    if families.is_empty() {
        families.push("files");
    }
    families
}

fn prioritized_family_tools(prompt: &str, families: &[&str]) -> Vec<&'static str> {
    let mut prioritized_tools: Vec<&str> = Vec::new();
    let lower = prompt.to_ascii_lowercase();
    let cue_tools: [(&str, &[&str]); 21] = [
        (
            "runs_list",
            &["list runs", "active runs", "running tasks", "show runs"],
        ),
        (
            "daemon_status",
            &["daemon status", "ring status", "health", "server status"],
        ),
        (
            "run_cancel",
            &[
                "stop run",
                "cancel run",
                "stop task",
                "cancel task",
                "abort",
            ],
        ),
        ("run_resume", &["resume run", "resume task", "interrupted"]),
        (
            "telemetry_query",
            &[
                "telemetry",
                "metric",
                "metrics",
                "sensor",
                "vibration",
                "reading",
                "plant",
            ],
        ),
        (
            "telemetry_record",
            &["record telemetry", "log metric", "record metric"],
        ),
        (
            "extract_fields",
            &["invoice", "extract", "vendor", "total", "field"],
        ),
        (
            "read_document",
            &[
                "read",
                "summary",
                "summarize",
                "list",
                "written",
                "docx",
                "pdf",
                "xlsx",
                "xls",
                "excel",
                "spreadsheet",
                "csv",
            ],
        ),
        (
            "extract_table",
            &[
                "table",
                "column",
                "row",
                "xlsx",
                "xls",
                "excel",
                "spreadsheet",
                "csv",
            ],
        ),
        (
            "make_docx",
            &["word", "docx", "memo", "report", "word document"],
        ),
        (
            "make_xlsx",
            &[
                "create xlsx",
                "make xlsx",
                "create spreadsheet",
                "into xlsx",
                "into excel",
            ],
        ),
        (
            "make_dir",
            &["folder", "directory", "mkdir", "sub-folder", "subfolder"],
        ),
        (
            "kb_search",
            &["knowledge base", "kb_search", "formula", "vault", "sop"],
        ),
        (
            "company_search",
            &[
                "company",
                "company vault",
                "knowledge base",
                "formula",
                "vault",
            ],
        ),
        (
            "read_note",
            &["note", "vault", "company vault", "operations/"],
        ),
        ("copy_files", &["copy", "duplicate", "backup"]),
        ("move_files", &["move", "organize", "sort", "put", "place"]),
        ("rename_files", &["rename"]),
        ("trash_files", &["trash", "delete", "remove"]),
        (
            "search_files",
            &[
                "find",
                "search",
                "downloads",
                "desktop",
                "documents",
                "workspace",
            ],
        ),
        ("list_dir", &["list files", "inside", "contents"]),
    ];
    for (tool, needles) in cue_tools {
        let in_family = families.iter().any(|f| family_tools(f).contains(&tool));
        if in_family && needles.iter().any(|n| contains_word_phrase(&lower, n)) {
            prioritized_tools.push(tool);
        }
    }
    for (tool, needles) in [
        ("email_send", &["email", "mail", "send", "reply"][..]),
        (
            "memory_save",
            &["remember", "memory", "preference", "belongs in"][..],
        ),
    ] {
        let in_family = families.iter().any(|f| family_tools(f).contains(&tool));
        if in_family
            && needles.iter().any(|n| contains_word_phrase(&lower, n))
            && !prioritized_tools.contains(&tool)
        {
            prioritized_tools.push(tool);
        }
    }
    for fam in families {
        for tool in family_tools(fam) {
            if !prioritized_tools.contains(tool) {
                prioritized_tools.push(*tool);
            }
        }
    }
    prioritized_tools
}

const LOOP_MAX_TOOLS: usize = 12;

/// Build the native-loop tool catalogue (up to 12 concrete tools, no recipe IDs or sentinel).
pub fn loop_tool_catalogue(
    prompt: &str,
    candidate_recipes: &[String],
    recipes: &[Recipe],
    extra_families: &[&str],
    include_ask_agent: bool,
) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    let push_unique = |list: &mut Vec<String>, item: &str| {
        if !item.is_empty() && !list.iter().any(|existing| existing == item) {
            list.push(item.to_owned());
        }
    };
    let families = collect_candidate_families(prompt, candidate_recipes, recipes, extra_families);
    let prioritized = prioritized_family_tools(prompt, &families);
    let cap = if include_ask_agent {
        LOOP_MAX_TOOLS.saturating_sub(1)
    } else {
        LOOP_MAX_TOOLS
    };
    for tool in prioritized {
        if out.len() >= cap {
            break;
        }
        push_unique(&mut out, tool);
    }
    for cid in candidate_recipes {
        if let Some(r) = recipes.iter().find(|r| r.valid && &r.id == cid) {
            for step in &r.steps {
                if out.len() >= cap {
                    break;
                }
                push_unique(&mut out, &step.tool);
            }
        }
    }
    if include_ask_agent && out.len() < LOOP_MAX_TOOLS {
        push_unique(&mut out, "ask_agent");
    }
    out
}

/// Build the constrained `use` enum (up to 8 entries) for C8.1 `plan` / replan calls.
///
/// Always ends with `"cannot_do"`, includes candidate recipes, prioritized family loose tools,
/// and `"ask_agent"` when requested and slots permit.
pub fn planner_use_catalogue(
    prompt: &str,
    candidate_recipes: &[String],
    recipes: &[Recipe],
    extra_families: &[&str],
    include_ask_agent: bool,
) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    let push_unique = |list: &mut Vec<String>, item: &str| {
        if !item.is_empty() && !list.iter().any(|existing| existing == item) {
            list.push(item.to_owned());
        }
    };

    for cid in candidate_recipes {
        if recipes.iter().any(|r| r.valid && &r.id == cid) {
            push_unique(&mut out, cid);
        }
    }

    let families = collect_candidate_families(prompt, candidate_recipes, recipes, extra_families);
    let prioritized_tools = prioritized_family_tools(prompt, &families);

    let has_email_send_recipe = out
        .iter()
        .any(|c| c == "email_compose" || c == "email_reply");
    let reserve_tail = if include_ask_agent { 2 } else { 1 };
    let tool_cap = PLANNER_MAX_ENUM.saturating_sub(reserve_tail);
    for tool in prioritized_tools {
        if tool == "email_send" && has_email_send_recipe {
            continue;
        }
        if out.len() >= tool_cap {
            break;
        }
        push_unique(&mut out, tool);
    }

    if include_ask_agent && out.len() < PLANNER_MAX_ENUM {
        if out.len() == PLANNER_MAX_ENUM - 1 && !out.iter().any(|x| x == "ask_agent") {
            out.pop();
        }
        push_unique(&mut out, "ask_agent");
    }
    push_unique(&mut out, "cannot_do");
    out.truncate(PLANNER_MAX_ENUM);
    if !out.iter().any(|x| x == "cannot_do") {
        if out.len() == PLANNER_MAX_ENUM {
            out.pop();
        }
        out.push("cannot_do".to_owned());
    }
    out
}

/// The folders a prompt names, and whether one of them is where something should go, as in
/// "put report.txt on my Desktop".
fn named_roots(prompt: &str, available_roots: &[String]) -> (Vec<String>, bool) {
    let lower = prompt.to_ascii_lowercase();
    let roots = available_roots
        .iter()
        .map(|r| regex::escape(&r.to_ascii_lowercase()))
        .collect::<Vec<_>>()
        .join("|");
    let (Ok(any_root), Ok(destination)) = (
        Regex::new(&format!(r"\b(?:{roots})\b")),
        Regex::new(&format!(
            r"\b(?:(?:put|move|copy|place|save|drop|send)\b[^!?;]*?\b(?:to|onto|into)|(?:put|place|save|drop)\b[^!?;]*?\b(?:on|in))\s+(?:my\s+|the\s+)?(?:{roots})\b"
        )),
    ) else {
        return (Vec::new(), false);
    };
    let named = any_root
        .find_iter(&lower)
        .map(|m| m.as_str().to_owned())
        .collect();
    (named, destination.is_match(&lower))
}

/// The user said where files go, and `dest` is in a folder they never mentioned.
pub(crate) fn misses_named_destination(
    prompt: &str,
    dest: &str,
    available_roots: &[String],
) -> Option<String> {
    let (named, has_destination) = named_roots(prompt, available_roots);
    let root = dest.split(':').next().unwrap_or_default().trim();
    (has_destination && !named.iter().any(|n| n.eq_ignore_ascii_case(root))).then(|| {
        named
            .iter()
            .map(|n| format!("{n}:/"))
            .collect::<Vec<_>>()
            .join(" or ")
    })
}

/// Extract virtual root prefixes explicitly named in the user prompt (e.g. `"downloads:/"`).
pub fn extract_prompt_source_roots(prompt: &str, available_roots: &[String]) -> Vec<String> {
    let lower = prompt.to_ascii_lowercase();
    let (named, has_destination) = named_roots(prompt, available_roots);
    if has_destination && named.len() == 1 {
        return Vec::new(); // the only folder named is where the result goes
    }
    let mut roots = Vec::new();
    for root in available_roots {
        let pattern = format!(r"\b{}\b", regex::escape(&root.to_ascii_lowercase()));
        if let Ok(re) = Regex::new(&pattern) {
            if re.is_match(&lower) {
                let vp = format!("{root}:/");
                if !roots.iter().any(|existing| existing == &vp) {
                    roots.push(vp);
                }
            }
        }
    }
    roots
}

fn prompt_references_local_attachment(prompt: &str) -> bool {
    let Ok(root_re) = Regex::new(r"(?i)\b(downloads|desktop|documents|workspace)\b") else {
        return false;
    };
    let Ok(file_re) = Regex::new(
        r"(?i)\b(file|files|spreadsheet|xlsx|xls|csv|pdf|docx?|pptx?|document|report|attach|attachment)\b|\bfrom\s+(?:my\s+)?(?:downloads|desktop|documents|workspace)\b",
    ) else {
        return false;
    };
    root_re.is_match(prompt) && file_re.is_match(prompt)
}

pub fn loose_tool_families_for_prompt(prompt: &str) -> Option<Vec<&'static str>> {
    let mut fams: Vec<&'static str> = Vec::new();
    if detect_meta_control_intent(prompt).is_some() {
        fams.push("meta");
    }
    let doc_report_re = Regex::new(
        r"(?i)\b(?:word\s+document|docx|xlsx|excel|pptx|memo|report|extract|invoice|vendor|table|telemetry|metrics?|sensor|readings?)\b",
    )
    .ok();
    if doc_report_re.is_some_and(|re| re.is_match(prompt)) {
        fams.push("report");
    }

    let knowledge_search_re = Regex::new(
        r"(?i)\b(?:search|query|look\s+up|find)\b.*\b(?:knowledge(?:\s+base)?|kb|formula|vault|company)\b",
    )
    .ok();
    if (prompt.to_ascii_lowercase().contains("kb_search")
        || knowledge_search_re.is_some_and(|re| re.is_match(prompt)))
        && !fams.contains(&"report")
    {
        fams.push("report");
    }

    if let Ok(mkdir_re) =
        Regex::new(r"(?i)\b(?:make|create)\s+(?:a\s+|an\s+)?(?:new\s+)?(?:folder|dir|directory)\b")
    {
        if mkdir_re.is_match(prompt) && !fams.contains(&"files") {
            fams.push("files");
        }
    }

    let root_re = Regex::new(r"(?i)\b(downloads|desktop|documents|workspace)\b").ok();
    let fs_verb_re = Regex::new(
        r"(?i)\b(copy|duplicate|move|put|place|rename|delete|trash|remove|list|find|search|read|open)\b",
    )
    .ok();
    if root_re.is_some_and(|re| re.is_match(prompt))
        && fs_verb_re.is_some_and(|re| re.is_match(prompt))
        && !fams.contains(&"files")
    {
        fams.push("files");
    }

    // Vault/company note reads route through the report family (loop) so the
    // `read_note` tool is available in the catalogue (B1/RC4).
    let lower_note = prompt.to_ascii_lowercase();
    let looks_like_note_read = lower_note.contains("vault note")
        || lower_note.contains("company vault")
        || (lower_note.contains("note")
            && (lower_note.contains("read") || lower_note.contains("summar")))
        || (lower_note.contains("operations/") && lower_note.contains(".md"));
    if looks_like_note_read && !fams.contains(&"report") {
        fams.push("report");
    }

    if fams.is_empty() {
        None
    } else {
        Some(fams)
    }
}

fn conjunction_second_clause_recipes(prompt: &str, recipes: &[Recipe]) -> Vec<String> {
    let mut verb_to_recipes: BTreeSet<(String, String)> = BTreeSet::new();
    for r in recipes {
        if r.valid {
            for v in &r.matcher.verbs {
                let low = v.trim().to_ascii_lowercase();
                if !low.is_empty() {
                    verb_to_recipes.insert((low, r.id.clone()));
                }
            }
        }
    }
    if verb_to_recipes.is_empty() {
        return Vec::new();
    }

    let mut extra_recipes: Vec<String> = Vec::new();
    let mut matched_conj = false;

    if let Ok(strong_conj_re) = Regex::new(r"(?i)(?:,\s*and\b|\b(?:and\s+then|then|and\s+also)\b)")
    {
        for m in strong_conj_re.find_iter(prompt) {
            let after = &prompt[m.end()..];
            let words: Vec<String> = after
                .split_whitespace()
                .take(6)
                .map(|w| {
                    w.trim_matches(|c: char| !c.is_alphanumeric())
                        .to_ascii_lowercase()
                })
                .filter(|w| !w.is_empty())
                .collect();
            for (v, rid) in &verb_to_recipes {
                if words.iter().any(|w| w == v) {
                    matched_conj = true;
                    if !extra_recipes.iter().any(|x| x == rid) {
                        extra_recipes.push(rid.clone());
                    }
                }
            }
            if m.as_str().to_ascii_lowercase().contains("and then") && !words.is_empty() {
                matched_conj = true;
            }
        }
    }

    if let Ok(plain_and_re) = Regex::new(r"(?i)\band\b") {
        for m in plain_and_re.find_iter(prompt) {
            let after = &prompt[m.end()..];
            let words: Vec<String> = after
                .split_whitespace()
                .take(2)
                .map(|w| {
                    w.trim_matches(|c: char| !c.is_alphanumeric())
                        .to_ascii_lowercase()
                })
                .filter(|w| !w.is_empty())
                .collect();
            for (v, rid) in &verb_to_recipes {
                if words.iter().any(|w| w == v) {
                    matched_conj = true;
                    if !extra_recipes.iter().any(|x| x == rid) {
                        extra_recipes.push(rid.clone());
                    }
                }
            }
        }
    }

    if matched_conj && extra_recipes.is_empty() {
        if let Some(first) = recipes.iter().find(|r| r.valid) {
            extra_recipes.push(first.id.clone());
        }
    }
    extra_recipes
}

pub fn folder_mentions(prompt: &str, available_roots: &[String]) -> Vec<String> {
    if available_roots.is_empty() {
        return Vec::new();
    }
    let root_alt = available_roots
        .iter()
        .map(|r| regex::escape(&r.to_ascii_lowercase()))
        .collect::<Vec<_>>()
        .join("|");
    let pattern = format!(
        r"(?i)\b({root_alt})\b(?:\s*(?::)?\s*/\s*([A-Za-z0-9_][A-Za-z0-9 _.\-]*(?:/[A-Za-z0-9_][A-Za-z0-9 _.\-]*)*))?"
    );
    let Ok(re) = Regex::new(&pattern) else {
        return Vec::new();
    };
    let mut out = Vec::new();
    for cap in re.captures_iter(prompt) {
        let root = cap[1].to_ascii_lowercase();
        if !available_roots.iter().any(|r| r == &root) {
            continue;
        }
        let rel = cap
            .get(2)
            .map(|m| truncate_rel_at_stop_word(m.as_str()))
            .map(|r| strip_file_leaf_from_folder_rel(&r))
            .filter(|r| !r.is_empty());
        let vpath = match rel {
            Some(rel) => format!("{root}:/{rel}"),
            None => format!("{root}:/"),
        };
        if !out.contains(&vpath) {
            out.push(vpath);
        }
    }
    out
}

fn truncate_rel_at_stop_word(raw: &str) -> String {
    let lower = raw.to_ascii_lowercase();
    let mut end = raw.len();
    for stop in [
        " into ", " in ", " to ", " onto ", " on ", " and ", " or ", " for ", " with ", " from ",
        " the ", " a ", " an ", " my ", " your ", " this ", " that ", " it ",
    ] {
        if let Some(idx) = lower.find(stop) {
            end = end.min(idx);
        }
    }
    let mut rel = raw[..end].trim().to_owned();
    for suffix in [
        " folder",
        " folders",
        " dir",
        " dirs",
        " directory",
        " directories",
    ] {
        if let Some(stripped) = rel
            .to_ascii_lowercase()
            .strip_suffix(suffix)
            .filter(|s| !s.trim().is_empty())
        {
            rel = rel[..stripped.len()].trim_end().to_owned();
            break;
        }
    }
    rel.trim_end_matches(|c: char| !c.is_alphanumeric() && c != '_' && c != '-')
        .to_owned()
}

fn strip_file_leaf_from_folder_rel(rel: &str) -> String {
    let trimmed = rel.trim_matches('/');
    let leaf = trimmed.rsplit('/').next().unwrap_or("");
    let is_file = leaf.rsplit_once('.').is_some_and(|(stem, ext)| {
        !stem.is_empty()
            && matches!(
                ext.to_ascii_lowercase().as_str(),
                "pdf"
                    | "doc"
                    | "docx"
                    | "xls"
                    | "xlsx"
                    | "csv"
                    | "txt"
                    | "md"
                    | "ppt"
                    | "pptx"
                    | "json"
                    | "log"
                    | "png"
                    | "jpg"
                    | "jpeg"
                    | "zip"
            )
    });
    if is_file {
        trimmed
            .rsplit_once('/')
            .map(|(parent, _)| parent.to_owned())
            .unwrap_or_default()
    } else {
        trimmed.to_owned()
    }
}

fn pin_vpath_slots(
    prompt: &str,
    slots: &BTreeMap<String, SlotDef>,
    available_roots: &[String],
) -> BTreeMap<String, Value> {
    let mentions = folder_mentions(prompt, available_roots);
    let mut out = BTreeMap::new();
    if mentions.is_empty() {
        return out;
    }
    let has_source = slots.values().any(|d| {
        d.pin.as_deref() == Some("source_root")
            && (d.slot_type == "vpath_dir" || d.slot_type == "vpath_file")
    });
    for (name, def) in slots {
        if def.slot_type != "vpath_dir" && def.slot_type != "vpath_file" {
            continue;
        }
        match def.pin.as_deref() {
            Some("source_root") => {
                if let Some(first) = mentions.first() {
                    out.insert(name.clone(), Value::String(first.clone()));
                }
            }
            Some("dest_root") => {
                // Dest never inherits the source mention; a bare mention on a
                // different root (or with no default) pins as-is, so X10 still
                // pins desktop:/.
                let candidates: Vec<&String> =
                    mentions.iter().skip(usize::from(has_source)).collect();
                let multi = candidates
                    .iter()
                    .find(|m| m.split_once(":/").is_some_and(|(_, rel)| !rel.is_empty()));
                if let Some(dest) = multi {
                    out.insert(name.clone(), Value::String((*dest).clone()));
                } else if let Some(first) = candidates.first() {
                    let default_vpath = def.default.as_ref().and_then(|d| d.as_str());
                    let same_root = default_vpath.and_then(|d| d.split_once(":/").map(|(r, _)| r))
                        == first.split_once(":/").map(|(r, _)| r);
                    if !same_root {
                        out.insert(name.clone(), Value::String((*first).clone()));
                    } else if let Some(default) = default_vpath.filter(|d| d.contains(":/")) {
                        // Bare mention on the default's root: the explicit
                        // default rel (e.g. desktop:/Projects) beats both the
                        // bare mention and any model guess.
                        out.insert(name.clone(), Value::String(default.to_owned()));
                    }
                }
            }
            _ => {}
        }
    }
    out
}

fn pin_rename_affixes(prompt: &str) -> BTreeMap<String, Value> {
    let mut out = BTreeMap::new();
    let clean = |s: &str| {
        s.trim()
            .trim_matches(|c: char| c == '"' || c == '\'' || c == '`')
            .trim_end_matches(|c: char| c.is_ascii_punctuation() && c != '_' && c != '-')
            .to_owned()
    };
    for (pattern, key) in [
        (
            r#"(?i)\bstarts?\s+with\s+["']?(\S+)|prefix(?:\s+of)?\s+["']?(\S+)|begin(?:ning)?\s+with\s+["']?(\S+)"#,
            "prefix",
        ),
        (
            r#"(?i)\bends?\s+with\s+["']?(\S+)|suffix(?:\s+of)?\s+["']?(\S+)"#,
            "suffix",
        ),
    ] {
        let Ok(re) = Regex::new(pattern) else {
            continue;
        };
        if let Some(cap) = re.captures(prompt) {
            if let Some(m) = cap.iter().skip(1).flatten().next() {
                let value = clean(m.as_str());
                if !value.is_empty() {
                    out.insert(key.to_owned(), Value::String(value));
                }
            }
        }
    }
    if let Ok(re) = Regex::new(r#"(?i)\breplace\s+["']?(\S+?)["']?\s+with\s+["']?(\S+)"#) {
        if let Some(cap) = re.captures(prompt) {
            let from = cap.get(1).map(|m| clean(m.as_str())).unwrap_or_default();
            let to = cap.get(2).map(|m| clean(m.as_str())).unwrap_or_default();
            if !from.is_empty() && !to.is_empty() {
                out.insert("replace_from".to_owned(), Value::String(from));
                out.insert("replace_to".to_owned(), Value::String(to));
            }
        }
    }
    if let Some(filter) = pin_name_filter(prompt) {
        out.insert("name_filter".to_owned(), Value::String(filter));
    }
    out
}

pub fn pin_name_filter(prompt: &str) -> Option<String> {
    if let Ok(ext_re) = Regex::new(
        r"(?i)\b([A-Za-z0-9][A-Za-z0-9_.\-]{1,80}\.(?:pdf|docx?|xlsx?|pptx?|csv|txt|md))\b",
    ) {
        if let Some(cap) = ext_re.captures(prompt) {
            if let Some(m) = cap.get(1) {
                return Some(m.as_str().to_owned());
            }
        }
    }
    let generic_plural = |w: &str| {
        matches!(
            w.to_ascii_lowercase().as_str(),
            "invoices"
                | "invoice"
                | "files"
                | "file"
                | "documents"
                | "document"
                | "docs"
                | "doc"
                | "pdfs"
                | "pdf"
                | "scans"
                | "scan"
                | "images"
                | "image"
                | "records"
                | "items"
        )
    };
    for (idx, pattern) in [
        r"(?i)\bthe\s+(?:[A-Za-z0-9_]+\s+){0,2}?([A-Za-z0-9_]+)\s+(pdfs?|files?|documents?|csvs?|spreadsheets?|images?|quotes?)\b",
        r"(?i)\bhow\s+many\s+([A-Za-z0-9_]+)\b",
    ]
    .iter()
    .enumerate()
    {
        let Ok(re) = Regex::new(pattern) else {
            continue;
        };
        if let Some(cap) = re.captures(prompt) {
            let word = cap.get(1).map(|m| m.as_str()).unwrap_or_default();
            if !word.is_empty() && (idx == 0 || !generic_plural(word)) {
                return Some(word.to_owned());
            }
        }
    }
    None
}

fn pin_what_changed(prompt: &str, available_roots: &[String]) -> BTreeMap<String, Value> {
    let mut out = BTreeMap::new();
    let lower = prompt.to_ascii_lowercase();
    let words: Vec<&str> = lower
        .split(|c: char| !c.is_ascii_alphanumeric())
        .filter(|w| !w.is_empty())
        .collect();
    let number_words = [
        ("one", 1),
        ("two", 2),
        ("three", 3),
        ("four", 4),
        ("five", 5),
        ("six", 6),
        ("seven", 7),
        ("eight", 8),
        ("nine", 9),
        ("ten", 10),
    ];
    for w in &words {
        if let Ok(n) = w.parse::<u64>() {
            if (1..=200).contains(&n) {
                out.insert("limit".to_owned(), Value::from(n));
                break;
            }
        }
        if let Some((_, n)) = number_words.iter().find(|(word, _)| word == w) {
            out.insert("limit".to_owned(), Value::from(*n));
            break;
        }
    }
    let mut roots = Vec::new();
    for m in folder_mentions(prompt, available_roots) {
        if let Some((root, _)) = m.split_once(":/") {
            if !roots.contains(&root.to_owned()) {
                roots.push(root.to_owned());
            }
        }
    }
    if !roots.is_empty() {
        out.insert("roots".to_owned(), Value::String(roots.join(",")));
    }
    out
}

fn pin_email_query(prompt: &str) -> BTreeMap<String, Value> {
    let mut out = BTreeMap::new();
    let lower = prompt.to_ascii_lowercase();
    let has_topic = lower.contains("about")
        || lower.contains("regarding")
        || lower.contains("concerning")
        || prompt.contains('"');
    // NOTE: "yesterday" contains "today"; order matters.
    let window_days = [
        ("last month", 60),
        ("this month", 30),
        ("last week", 14),
        ("this week", 7),
        ("yesterday", 1),
        ("today", 0),
    ]
    .iter()
    .find(|(w, _)| lower.contains(w))
    .map(|(_, d)| *d);
    let Some(days) = window_days else {
        return out;
    };
    if !has_topic {
        out.insert("query".to_owned(), Value::String(String::new()));
    }
    let since = (Utc::now() - Duration::days(days))
        .format("%Y-%m-%d")
        .to_string();
    out.insert("since".to_owned(), Value::String(since));
    out
}

/// True when the prompt asks to reach an offline-impossible external target.
pub fn has_external_destination(prompt: &str) -> bool {
    Regex::new(
        r"(?i)\b(sharepoint|onedrive|google drive|dropbox|teams|slack)\b|upload\s+to|post\s+to",
    )
    .map(|re| re.is_match(prompt))
    .unwrap_or(false)
}

/// Deterministic slot values parsed from the prompt in code (RISKS R1).
/// The executor overrides model-filled values with these; model call counts
/// stay unchanged so scripted runs keep their shape.
pub fn pin_explicit_slot_values(
    prompt: &str,
    rec: &Recipe,
    available_roots: &[String],
) -> BTreeMap<String, Value> {
    let mut out = pin_vpath_slots(prompt, &rec.slots, available_roots);
    out.extend(pin_recipe_specific_slots(prompt, rec, available_roots));
    out
}

/// Planner-route pins (S3): prompt-only, never planner intent. Vpath pins apply
/// only when the prompt names a single folder — multi-folder prompts cannot
/// attribute mentions per instance, so those slots stay model-filled.
pub fn pin_planner_slot_values(
    prompt: &str,
    rec: &Recipe,
    available_roots: &[String],
) -> BTreeMap<String, Value> {
    let mut out = BTreeMap::new();
    if folder_mentions(prompt, available_roots).len() <= 1 {
        out.extend(pin_vpath_slots(prompt, &rec.slots, available_roots));
    }
    out.extend(pin_recipe_specific_slots(prompt, rec, available_roots));
    out
}

fn pin_recipe_specific_slots(
    prompt: &str,
    rec: &Recipe,
    available_roots: &[String],
) -> BTreeMap<String, Value> {
    let mut out = BTreeMap::new();
    match rec.id.as_str() {
        "file_rename" => out.extend(pin_rename_affixes(prompt)),
        "what_changed" => out.extend(pin_what_changed(prompt, available_roots)),
        "email_summarize" => out.extend(pin_email_query(prompt)),
        "doc_summary" | "doc_extract_answer" | "sheet_answer"
            if rec.slots.contains_key("name_filter") =>
        {
            if let Some(filter) = pin_name_filter(prompt) {
                out.insert("name_filter".to_owned(), Value::String(filter));
            } else if rec.id == "doc_extract_answer"
                && Regex::new(r"(?i)\binvoices?\b").is_ok_and(|re| re.is_match(prompt))
            {
                // Matches both `invoice_*` documents and `scan_INV-*` scanned invoices.
                out.insert("name_filter".to_owned(), Value::String("inv".to_owned()));
            }
        }
        "demo_organize_extract_email" | "email_compose"
            if prompt.to_ascii_lowercase().contains("supervisor") =>
        {
            // Role pin; resolves to the seeded supervisor contact via the
            // store (mail tasks seed contacts), like email_compose.
            out.insert(
                "recipient".to_owned(),
                Value::String("supervisor".to_owned()),
            );
        }
        _ => {}
    }
    out
}

/// Merge a prompt-derived vpath pin with the model value: the prompt's root
/// always wins, while rel comes from the pin when it names one and otherwise
/// from the model value when it agrees on the root (keeps specific model
/// rels like `downloads:/Invoices` under a bare `downloads:/` pin).
pub fn merge_vpath_slot_pin(pin: &Value, model: Option<&Value>) -> Value {
    let Some(code) = pin.as_str() else {
        return pin.clone();
    };
    let (code_root, code_rel) = split_vpath(code);
    if code_root.is_empty() {
        return pin.clone();
    }
    let (model_root, model_rel) = model
        .and_then(|v| v.as_str())
        .map(split_vpath)
        .unwrap_or(("", ""));
    let rel = if !code_rel.is_empty() {
        code_rel
    } else if model_root == code_root {
        model_rel
    } else {
        ""
    };
    if rel.is_empty() {
        Value::String(format!("{code_root}:/"))
    } else {
        Value::String(format!("{code_root}:/{rel}"))
    }
}

fn split_vpath(s: &str) -> (&str, &str) {
    match s.split_once(":/") {
        Some((root, rel)) => (root, rel.trim_start_matches('/')),
        None => (s, ""),
    }
}
fn has_compound_remember_clauses(prompt: &str) -> bool {
    let Ok(explicit_re) = Regex::new(r"(?i)(?:,\s*and\b|\band\s+(?:that|remember|also)\b)") else {
        return false;
    };
    if explicit_re.is_match(prompt) {
        return true;
    }

    let Ok(and_re) = Regex::new(r"(?i)\band\b") else {
        return false;
    };
    let Ok(stmt_verb_re) = Regex::new(r"(?i)\b(?:is|are|belongs?|goes?|lives?|prefers?)\b") else {
        return false;
    };
    let matched = and_re.find_iter(prompt).any(|m| {
        stmt_verb_re.is_match(&prompt[..m.start()]) && stmt_verb_re.is_match(&prompt[m.end()..])
    });
    matched
}

#[cfg(test)]
mod tests {
    use super::{extract_prompt_source_roots, misses_named_destination, route, Route};

    #[test]
    fn a_folder_named_only_as_destination_is_not_a_source() {
        let roots = ["desktop", "documents", "downloads"].map(str::to_owned);
        let sources = |prompt: &str| extract_prompt_source_roots(prompt, &roots);
        for prompt in [
            "put report.txt on my Desktop",
            "Move report.txt to the desktop",
            "save a summary in Documents",
        ] {
            assert!(sources(prompt).is_empty(), "{prompt}");
        }
        for prompt in [
            "move the files in Downloads",
            "list Downloads",
            "find the report on my downloads and put it away",
        ] {
            assert_eq!(sources(prompt), ["downloads:/"], "{prompt}");
        }
        // With more than one folder nothing changes.
        assert_eq!(
            sources("move report.txt from Downloads to my Desktop"),
            ["desktop:/", "downloads:/"]
        );
        let wrong = |prompt: &str, dest: &str| misses_named_destination(prompt, dest, &roots);
        let ask = "put report.txt on my Desktop";
        assert_eq!(wrong(ask, "workspace:/").as_deref(), Some("desktop:/"));
        assert_eq!(wrong(ask, "desktop:/Work"), None);
        assert_eq!(wrong("tidy up report.txt", "workspace:/"), None);
    }
    use crate::ring::recipe::{parse_recipe_str, Recipe};

    fn file_find_recipe() -> Vec<Recipe> {
        vec![parse_recipe_str(
            "file_find.toml",
            include_str!("../../../../recipes/file_find.toml"),
        )
        .expect("shipped file_find recipe is valid")]
    }

    #[test]
    fn single_root_file_find_stays_a_recipe() {
        assert_eq!(
            route("Find invoice files in downloads:/", &file_find_recipe()),
            Route::Recipe("file_find".to_owned())
        );
    }

    #[test]
    fn distinct_explicit_virtual_roots_plan_for_single_root_recipe() {
        let recipes = file_find_recipe();
        for prompt in [
            "Find files in downloads:/ and documents:/",
            "Find files in desktop:/ and workspace:/",
            "Find files in downloads:/ and workspace:/",
        ] {
            assert_eq!(
                route(prompt, &recipes),
                Route::Planner(vec!["file_find".to_owned()]),
                "prompt: {prompt}"
            );
        }
    }

    #[test]
    fn repeated_same_root_does_not_force_planner() {
        assert_eq!(
            route(
                "Find files in downloads:/Invoices and downloads:/Reports",
                &file_find_recipe()
            ),
            Route::Recipe("file_find".to_owned())
        );
    }

    #[test]
    fn word_boundary_cues_avoid_substring_false_positives() {
        assert_eq!(super::PLANNER_MAX_ENUM, 12);
        assert!(super::contains_word_phrase("send an email today", "email"));
        assert!(!super::contains_word_phrase("check blackmail note", "email"));
        assert!(!super::contains_word_phrase("compute totals", "put"));
        assert!(!super::contains_word_phrase("assorted items", "sort"));
        assert!(!super::contains_word_phrase("descend into logs", "send"));
    }
}
