use crate::ring::types::RingBotPersona;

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
        _ => "slate",
    }
}

pub fn normalize_avatar_color(raw: &str, default_color: &str) -> String {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return default_color.to_owned();
    }
    trimmed.to_owned()
}

pub fn normalize_avatar_glyph(raw: &str, default_glyph: &str) -> String {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return default_glyph.to_owned();
    }
    trimmed.to_owned()
}

pub fn fill_role_template(template: &str, _glossary: &RoleTemplateGlossary) -> String {
    template.to_owned()
}

pub fn build_cache_stable_system_prompt(
    _persona: &RingBotPersona,
    base_rules: &str,
    _glossary: Option<&RoleTemplateGlossary>,
) -> String {
    base_rules.to_owned()
}
