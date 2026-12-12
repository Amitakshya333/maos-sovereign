use crate::temp::TempWorkDir;
use image::GenericImageView;
use regex::Regex;
use serde::{Deserialize, Serialize};
use sovereign_types::{Result, SovereignError, VisionClient};
use std::collections::HashSet;
use std::path::Path;
use std::sync::OnceLock;

/// Minimum number of distinct equipment tags in OCR text to trigger P&ID/drawing
/// classification when accompanied by sparse prose.
pub const MIN_DRAWING_TAG_COUNT: usize = 3;

/// Maximum non-tag prose characters for OCR output to count as sparse prose.
pub const MAX_DRAWING_PROSE_CHARS: usize = 120;

/// Strict-JSON prompt sent to the Vision LLM for each 2x2 P&ID / drawing tile.
pub const VLM_TILE_PROMPT: &str = "Inspect this 2x2 P&ID / technical drawing tile. Return ONLY strict JSON matching {\"tags\":[],\"values\":[],\"notes\":[]} with no extra prose. Put equipment/instrument IDs in tags, process measurements/setpoints/units in values, and concise factual observations in notes.";

fn tag_regex() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"\b([A-Z]{1,6}-[A-Z0-9]{1,5})\b").expect("valid tag regex"))
}

fn filename_hint_regex() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| {
        Regex::new(r"(?i)(?:^|[^a-z0-9])(p&id|p[-_]?id|pid|drawings?|schematics?)(?:$|[^a-z0-9])")
            .expect("valid drawing hint regex")
    })
}

/// Result of classifying whether an image / rendered page is a drawing or P&ID.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DrawingClassification {
    pub filename_hint: bool,
    pub tag_count: usize,
    pub non_tag_chars: usize,
    pub is_drawing: bool,
}

/// Structured facts extracted from one VLM tile or merged across all 2x2 tiles.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct VlmTileFacts {
    #[serde(default)]
    pub tags: Vec<String>,
    #[serde(default)]
    pub values: Vec<String>,
    #[serde(default)]
    pub notes: Vec<String>,
}

/// Returns `true` if the file name hints at a drawing, P&ID, or schematic.
pub fn filename_hints_drawing(path: &Path) -> bool {
    path.file_name()
        .and_then(|name| name.to_str())
        .is_some_and(|name| filename_hint_regex().is_match(name))
}

/// Classify a file + OCR text as a drawing / P&ID when either:
/// - the filename hints at a drawing / P&ID (`pid`, `drawing`, `p&id`, `schematic`), or
/// - OCR finds `>= 3` distinct equipment tags with `< 120` non-tag prose chars.
pub fn classify_drawing(path: &Path, ocr_text: &str) -> DrawingClassification {
    let filename_hint = filename_hints_drawing(path);
    let re = tag_regex();

    let mut distinct_tags = HashSet::new();
    for cap in re.captures_iter(ocr_text) {
        if let Some(m) = cap.get(1) {
            distinct_tags.insert(m.as_str().to_string());
        }
    }

    let stripped = re.replace_all(ocr_text, " ");
    let collapsed = stripped.split_whitespace().collect::<Vec<_>>().join(" ");
    let tag_count = distinct_tags.len();
    let non_tag_chars = collapsed.chars().count();
    let ocr_hint = tag_count >= MIN_DRAWING_TAG_COUNT && non_tag_chars < MAX_DRAWING_PROSE_CHARS;

    DrawingClassification {
        filename_hint,
        tag_count,
        non_tag_chars,
        is_drawing: filename_hint || ocr_hint,
    }
}

/// Strip optional markdown fences and parse strict JSON `{tags, values, notes}`.
pub fn parse_vlm_tile_json(raw: &str) -> Result<VlmTileFacts> {
    let trimmed = raw.trim();
    let without_fence = strip_markdown_fence(trimmed);

    if let Ok(parsed) = serde_json::from_str::<VlmTileFacts>(without_fence) {
        return Ok(parsed);
    }

    if let (Some(start), Some(end)) = (without_fence.find('{'), without_fence.rfind('}')) {
        if start < end {
            let slice = &without_fence[start..=end];
            if let Ok(parsed) = serde_json::from_str::<VlmTileFacts>(slice) {
                return Ok(parsed);
            }
        }
    }

    Err(SovereignError::InvalidInput(format!(
        "VLM tile response is not valid {{tags, values, notes}} JSON: {trimmed}"
    )))
}

fn strip_markdown_fence(s: &str) -> &str {
    let Some(rest) = s.strip_prefix("```") else {
        return s;
    };
    let after_lang = rest
        .strip_prefix("json")
        .or_else(|| rest.strip_prefix("JSON"))
        .unwrap_or(rest);
    let body = after_lang.trim_start_matches(['\r', '\n']);
    body.strip_suffix("```").unwrap_or(body).trim()
}

/// Deduplicate and merge facts across multiple VLM tiles while preserving order.
pub fn merge_tile_facts(tiles: &[VlmTileFacts]) -> VlmTileFacts {
    let mut merged = VlmTileFacts::default();
    let mut seen_tags = HashSet::new();
    let mut seen_values = HashSet::new();
    let mut seen_notes = HashSet::new();

    for tile in tiles {
        push_unique(&tile.tags, &mut seen_tags, &mut merged.tags);
        push_unique(&tile.values, &mut seen_values, &mut merged.values);
        push_unique(&tile.notes, &mut seen_notes, &mut merged.notes);
    }

    merged
}

fn push_unique(src: &[String], seen: &mut HashSet<String>, dst: &mut Vec<String>) {
    for item in src {
        let normalized = item.trim();
        if !normalized.is_empty() && seen.insert(normalized.to_string()) {
            dst.push(normalized.to_string());
        }
    }
}

/// Split `image_path` into a 2x2 grid using [`GenericImageView::view`], call
/// `vision.describe_image` for each quadrant, and merge the parsed JSON facts.
pub async fn tile_and_describe_drawing(
    image_path: &Path,
    vision: &dyn VisionClient,
    prompt: Option<&str>,
) -> Result<VlmTileFacts> {
    crate::pipeline::check_image_safety(image_path)?;
    let img = image::open(image_path).map_err(|e| {
        SovereignError::Io(format!(
            "failed to open drawing image {}: {e}",
            image_path.display()
        ))
    })?;

    let (width, height) = img.dimensions();
    if width < 2 || height < 2 {
        return Err(SovereignError::InvalidInput(format!(
            "drawing image {} ({width}x{height}) is too small for 2x2 tiling",
            image_path.display()
        )));
    }

    let half_w = width / 2;
    let half_h = height / 2;
    let quadrants = [
        ("q1_tl", 0, 0, half_w, half_h),
        ("q2_tr", half_w, 0, width - half_w, half_h),
        ("q3_bl", 0, half_h, half_w, height - half_h),
        ("q4_br", half_w, half_h, width - half_w, height - half_h),
    ];

    let work_dir = TempWorkDir::new("sovereign_vlm_tiles")?;
    let prompt_text = prompt.unwrap_or(VLM_TILE_PROMPT);
    let mut tile_results = Vec::with_capacity(quadrants.len());

    for (label, x, y, tw, th) in quadrants {
        let tile_path = work_dir.path().join(format!("tile_{label}.png"));
        let sub_image = img.view(x, y, tw, th).to_image();
        sub_image.save(&tile_path).map_err(|e| {
            SovereignError::Io(format!("failed to write tile {}: {e}", tile_path.display()))
        })?;

        let raw = vision.describe_image(&tile_path, prompt_text).await?;
        let parsed = match parse_vlm_tile_json(&raw) {
            Ok(facts) => facts,
            Err(err) => {
                tracing::warn!(tile = label, error = %err, "VLM returned non-JSON tile output; preserving raw note for review");
                VlmTileFacts {
                    tags: Vec::new(),
                    values: Vec::new(),
                    notes: vec![format!("[{label} unparsed] {}", raw.trim())],
                }
            }
        };
        tile_results.push(parsed);
    }

    Ok(merge_tile_facts(&tile_results))
}

/// Format merged VLM facts and optional OCR text into a KB document body.
pub fn format_vlm_kb_text(facts: &VlmTileFacts, ocr_text: &str) -> String {
    let mut out = String::from("[VLM P&ID / Drawing Extraction]\n");
    if !facts.tags.is_empty() {
        out.push_str("Tags: ");
        out.push_str(&facts.tags.join(", "));
        out.push('\n');
    }
    if !facts.values.is_empty() {
        out.push_str("Values: ");
        out.push_str(&facts.values.join("; "));
        out.push('\n');
    }
    if !facts.notes.is_empty() {
        out.push_str("Notes:\n");
        for note in &facts.notes {
            out.push_str("- ");
            out.push_str(note);
            out.push('\n');
        }
    }
    let ocr_trimmed = ocr_text.trim();
    if !ocr_trimmed.is_empty() {
        out.push_str("\nOCR Text:\n");
        out.push_str(ocr_trimmed);
        out.push('\n');
    }
    out
}
