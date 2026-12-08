use crate::ring::types::RingBotPersona;
use regex::Regex;
use std::sync::OnceLock;

/// Canonical 16-name coworker avatar palette (DESIGN.md D4, ruling A10 / R3).
pub const D4_AVATAR_PALETTE: [&str; 16] = [
    "teal", "cyan", "sky", "blue", "indigo", "violet", "purple", "fuchsia", "pink", "rose", "red",
    "orange", "amber", "lime", "emerald", "slate",
];

/// Canonical coworker glyph identifiers (DESIGN.md D4, ruling A10).
pub const AVATAR_GLYPHS: [&str; 6] = [
    "analyst",
    "monitor",
    "writer",
    "librarian",
    "specialist",
    "monogram",
];

/// Domain glossary passed into [`fill_role_template`] to specialize generic role templates.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct RoleTemplateGlossary {
    pub org_kind: Option<String>,
    pub entity_singular: Option<String>,
    pub entity_plural: Option<String>,
    pub location_singular: Option<String>,
}

/// Default avatar palette color for shipped coworker IDs (ruling R3).
pub fn default_avatar_color_for_bot(bot_id: &str) -> &'static str {
    match bot_id {
        "lead" => "teal",
        "analyst" => "indigo",
        "doc-writer" | "writer" => "rose",
        "engineer" | "specialist" => "amber",
        "inspector" | "monitor" => "emerald",
        "librarian" => "sky",
        _ => "slate",
    }
}

/// Validate `avatar_color` against [`D4_AVATAR_PALETTE`], falling back to `"slate"` (never failing load).
pub fn normalize_avatar_color(raw: &str, default_color: &str) -> String {
    let trimmed = raw.trim().to_ascii_lowercase();
    let candidate = if trimmed.is_empty() {
        default_color.trim().to_ascii_lowercase()
    } else {
        trimmed
    };
    if let Some(found) = D4_AVATAR_PALETTE.iter().find(|&&c| c == candidate) {
        return (*found).to_owned();
    }
    tracing::warn!(
        avatar_color = %raw,
        "unknown avatar_color; falling back to 'slate'"
    );
    "slate".to_owned()
}

/// Validate `avatar_glyph` against [`AVATAR_GLYPHS`], falling back to `"monogram"`.
pub fn normalize_avatar_glyph(raw: &str, default_glyph: &str) -> String {
    let trimmed = raw.trim().to_ascii_lowercase();
    if trimmed.is_empty() {
        let def = default_glyph.trim().to_ascii_lowercase();
        if let Some(found) = AVATAR_GLYPHS.iter().find(|&&g| g == def) {
            return (*found).to_owned();
        }
        return "monogram".to_owned();
    }
    if let Some(found) = AVATAR_GLYPHS.iter().find(|&&g| g == trimmed) {
        return (*found).to_owned();
    }
    tracing::warn!(
        avatar_glyph = %raw,
        "unknown avatar_glyph; falling back to 'monogram'"
    );
    "monogram".to_owned()
}

fn any_placeholder_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"\{[a-zA-Z0-9_]+\}").expect("valid placeholder regex"))
}

/// Fill `{entity_singular}`, `{entity_plural}`, `{org_kind}`, `{location_singular}` placeholders
/// from `glossary`, falling back to neutral words (`"item"`, `"items"`, `"organisation"`, `"location"`)
/// whenever a slot is absent or empty.
pub fn fill_role_template(template: &str, glossary: &RoleTemplateGlossary) -> String {
    let pick = |opt: &Option<String>, fallback: &str| -> String {
        opt.as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .unwrap_or(fallback)
            .to_owned()
    };
    let org_kind = pick(&glossary.org_kind, "organisation");
    let entity_singular = pick(&glossary.entity_singular, "item");
    let entity_plural = pick(&glossary.entity_plural, "items");
    let location_singular = pick(&glossary.location_singular, "location");

    let replaced = template
        .replace("{org_kind}", &org_kind)
        .replace("{entity_singular}", &entity_singular)
        .replace("{entity_plural}", &entity_plural)
        .replace("{location_singular}", &location_singular);

    any_placeholder_re()
        .replace_all(&replaced, "item")
        .into_owned()
}

/// Build the cache-stable system prompt block (`PLAN.md` P2.2):
/// `<identity>` (name, persona) + `<role>` (template filled with glossary) + `<rules>`.
/// Volatile inputs (`<memory>`, `<context>`, `<now>`, thread documents) MUST NEVER enter this block.
pub fn build_cache_stable_system_prompt(
    persona: &RingBotPersona,
    base_rules: &str,
    glossary: Option<&RoleTemplateGlossary>,
) -> String {
    let default_glossary = RoleTemplateGlossary::default();
    let gl = glossary.unwrap_or(&default_glossary);
    let display_name = if persona.name.trim().is_empty() {
        "Coworker"
    } else {
        persona.name.trim()
    };
    let persona_voice = if persona.persona.trim().is_empty() {
        persona.description.trim()
    } else {
        persona.persona.trim()
    };
    let role_raw = if persona.system_prompt.trim().is_empty() {
        persona.description.trim()
    } else {
        persona.system_prompt.trim()
    };
    let filled_role = fill_role_template(role_raw, gl);
    let rules_body = base_rules.trim();
    format!(
        "<identity>\nName: {display_name}\nPersona: {persona_voice}\n</identity>\n<role>\n{filled_role}\n</role>\n<rules>\n{rules_body}\nMemory is not evidence: verify with a tool; newer evidence wins.\n</rules>"
    )
}
