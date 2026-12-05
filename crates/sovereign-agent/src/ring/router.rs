use crate::persona::restart_or_certification_refusal;
use crate::ring::recipe::Recipe;
use regex::Regex;
use std::collections::BTreeSet;

const PLANNER_MAX_ENUM: usize = 8;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Route {
    Refusal(String),
    Recipe(String),
    Planner(Vec<String>),
    Chat,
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

    Route::Recipe(hits[0].id.clone())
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
        ],
        "email" => &[
            "email_search",
            "email_read",
            "contacts_lookup",
            "email_draft",
            "email_send",
        ],
        "extract" | "report" => &[
            "search_files",
            "read_document",
            "kb_search",
            "verify_calculation",
            "make_xlsx",
            "make_docx",
            "make_pptx",
        ],
        "agents" => &["ask_agent", "read_document", "search_files", "kb_search"],
        "meta" => &["undo_last", "notify_user", "memory_save"],
        _ => &["search_files", "read_document", "kb_search"],
    }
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
    if families.is_empty() {
        if let Some(inferred) = loose_tool_families_for_prompt(prompt) {
            families.extend(inferred);
        } else {
            families.push("files");
        }
    }

    let mut prioritized_tools: Vec<&str> = Vec::new();
    let lower = prompt.to_ascii_lowercase();
    let cue_tools: [(&str, &[&str]); 10] = [
        (
            "make_dir",
            &["folder", "directory", "mkdir", "sub-folder", "subfolder"],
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
                "spreadsheet",
                "pdf",
                "downloads",
                "desktop",
                "documents",
            ],
        ),
        ("list_dir", &["list", "inside", "contents"]),
        (
            "read_document",
            &["read", "summary", "summarize", "docx", "pdf"],
        ),
        ("email_send", &["email", "mail", "send", "reply"]),
        (
            "memory_save",
            &["remember", "memory", "preference", "belongs in"],
        ),
    ];
    for (tool, needles) in cue_tools {
        let in_family = families.iter().any(|f| family_tools(f).contains(&tool));
        if in_family && needles.iter().any(|n| lower.contains(n)) {
            prioritized_tools.push(tool);
        }
    }
    for fam in &families {
        for tool in family_tools(fam) {
            if !prioritized_tools.contains(tool) {
                prioritized_tools.push(*tool);
            }
        }
    }

    let reserve_tail = if include_ask_agent { 2 } else { 1 };
    let tool_cap = PLANNER_MAX_ENUM.saturating_sub(reserve_tail);
    for tool in prioritized_tools {
        if out.len() >= tool_cap {
            break;
        }
        push_unique(&mut out, tool);
    }

    if include_ask_agent && out.len() < PLANNER_MAX_ENUM - 1 {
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

/// Extract virtual root prefixes explicitly named in the user prompt (e.g. `"downloads:/"`).
pub fn extract_prompt_source_roots(prompt: &str, available_roots: &[String]) -> Vec<String> {
    let lower = prompt.to_ascii_lowercase();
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

fn loose_tool_families_for_prompt(prompt: &str) -> Option<Vec<&'static str>> {
    let Ok(mkdir_re) =
        Regex::new(r"(?i)\b(?:make|create)\s+(?:a\s+|an\s+)?(?:new\s+)?(?:folder|dir|directory)\b")
    else {
        return None;
    };
    if mkdir_re.is_match(prompt) {
        return Some(vec!["files"]);
    }

    let Ok(root_re) = Regex::new(r"(?i)\b(downloads|desktop|documents|workspace)\b") else {
        return None;
    };
    let Ok(fs_verb_re) = Regex::new(
        r"(?i)\b(copy|duplicate|move|put|place|rename|delete|trash|remove|list|find|search|read|open)\b",
    ) else {
        return None;
    };
    if root_re.is_match(prompt) && fs_verb_re.is_match(prompt) {
        return Some(vec!["files"]);
    }
    None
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
