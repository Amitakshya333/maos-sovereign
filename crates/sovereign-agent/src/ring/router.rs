use crate::persona::restart_or_certification_refusal;
use crate::ring::recipe::Recipe;
use regex::Regex;
use std::collections::BTreeSet;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Route {
    Refusal(String),
    Recipe(String),
    Planner(Vec<String>),
    Chat,
}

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
        return Route::Chat;
    }

    if hits.len() >= 2 {
        return Route::Planner(hits.into_iter().map(|r| r.id.clone()).collect());
    }

    // Single hit: check for action-joining conjunction followed within 6 words by a recipe verb.
    if has_conjunction_with_verb(prompt, recipes) {
        return Route::Planner(hits.into_iter().map(|r| r.id.clone()).collect());
    }

    Route::Recipe(hits[0].id.clone())
}

fn has_conjunction_with_verb(prompt: &str, recipes: &[Recipe]) -> bool {
    let mut verbs: BTreeSet<String> = BTreeSet::new();
    for r in recipes {
        if r.valid {
            for v in &r.matcher.verbs {
                let low = v.trim().to_ascii_lowercase();
                if !low.is_empty() {
                    verbs.insert(low);
                }
            }
        }
    }
    if verbs.is_empty() {
        return false;
    }

    let Ok(conj_re) = Regex::new(r"(?i)(?:,\s*and\b|\b(?:and\s+then|then|and\s+also)\b)") else {
        return false;
    };

    for m in conj_re.find_iter(prompt) {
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
        if words.iter().any(|w| verbs.contains(w)) {
            return true;
        }
    }

    false
}
