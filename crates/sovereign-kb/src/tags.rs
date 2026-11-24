//! Deterministic equipment & SOP/document tag extraction for the knowledge graph.

use regex::Regex;
use std::collections::BTreeSet;
use std::sync::OnceLock;

/// Broad entity classification for extracted industrial tags.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum TagKind {
    Equipment,
    Doc,
}

impl TagKind {
    pub fn as_str(self) -> &'static str {
        match self {
            TagKind::Equipment => "equipment",
            TagKind::Doc => "doc",
        }
    }
}

/// Extracted deterministic tag with its entity kind.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct ExtractedTag {
    pub tag: String,
    pub kind: TagKind,
}

const DOC_PREFIXES: &[&str] = &[
    "SOP", "MAINT", "DOC", "WI", "STD", "ISO", "API", "ASME", "OSHA", "MAN", "PID",
];

fn tag_regex() -> &'static Regex {
    static TAG_RE: OnceLock<Regex> = OnceLock::new();
    TAG_RE.get_or_init(|| {
        Regex::new(r"\b([A-Z]{1,6}-[A-Z0-9]{1,6}(?:/[A-Z0-9]{1,4})?)\b")
            .expect("valid industrial tag regex")
    })
}

/// Extract unique industrial equipment tags (e.g. `P-101`, `P-101A/B`, `FT-201`, `HX-201`,
/// `PSV-401`) and document/SOP numbers (e.g. `SOP-01`, `MAINT-09`), sorted deterministically.
pub fn extract_tags(text: &str) -> Vec<ExtractedTag> {
    let mut seen = BTreeSet::new();
    for m in tag_regex().find_iter(text) {
        let raw = m.as_str();
        // Require at least one ASCII digit so ordinary all-caps hyphenated prose (e.g. HIGH-TEMP)
        // is not misclassified as an equipment or document tag.
        if !raw.bytes().any(|b| b.is_ascii_digit()) {
            continue;
        }
        let prefix = raw.split('-').next().unwrap_or_default();
        let kind = if DOC_PREFIXES.contains(&prefix) {
            TagKind::Doc
        } else {
            TagKind::Equipment
        };
        seen.insert(ExtractedTag {
            tag: raw.to_string(),
            kind,
        });
    }
    seen.into_iter().collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn extracts_equipment_and_doc_tags_ignores_plain_words() {
        let sample = "Per SOP-01 and MAINT-09, inspect P-101, P-101A/B, FT-201, HX-201, PSV-401 under HIGH-RISK conditions.";
        let tags: Vec<(String, TagKind)> = extract_tags(sample)
            .into_iter()
            .map(|t| (t.tag, t.kind))
            .collect();

        assert!(tags.contains(&("SOP-01".into(), TagKind::Doc)));
        assert!(tags.contains(&("MAINT-09".into(), TagKind::Doc)));
        assert!(tags.contains(&("P-101".into(), TagKind::Equipment)));
        assert!(tags.contains(&("P-101A/B".into(), TagKind::Equipment)));
        assert!(tags.contains(&("FT-201".into(), TagKind::Equipment)));
        assert!(tags.contains(&("HX-201".into(), TagKind::Equipment)));
        assert!(tags.contains(&("PSV-401".into(), TagKind::Equipment)));
        assert!(!tags.iter().any(|(t, _)| t == "HIGH-RISK"));
    }
}
