use crate::config::{ModelEntry, ModelRegistry};
use sovereign_types::{ModelRole, Result, TaskKind};
use std::path::Path;

const IMAGE_EXTENSIONS: [&str; 6] = ["png", "jpg", "jpeg", "webp", "bmp", "tif"];

/// Deterministic rule-based task router (zero LLM calls in the router, called once per task).
///
/// Routing rules (§3):
/// - Any image/scan/drawing attachment or explicit visual inspection bot/intent -> `TaskKind::Vision`
/// - Code, scripts, numeric calculation, or spreadsheet formulas -> `TaskKind::Code`
/// - Everything else -> `TaskKind::Reasoning`
pub fn route_task(
    prompt: &str,
    attachments: &[String],
    bot_default_role: Option<ModelRole>,
) -> TaskKind {
    if attachments.iter().any(|p| is_image_attachment(p)) {
        return TaskKind::Vision;
    }

    let lower = prompt.to_ascii_lowercase();
    if is_visual_prompt(&lower) {
        return TaskKind::Vision;
    }

    // Unattached Vision-bot turns that explicitly ask for KB/file/calc/doc text tools route to
    // Reasoning so tool-heavy lookups avoid unnecessary VLM swaps while generic inspector prompts
    // without image attachments still default to Vision.
    if bot_default_role == Some(ModelRole::Vision) {
        if attachments.is_empty() && has_explicit_text_tool_request(&lower) {
            return TaskKind::Reasoning;
        }
        return TaskKind::Vision;
    }

    if bot_default_role == Some(ModelRole::Code) {
        return TaskKind::Code;
    }

    if is_document_or_summary_prompt(&lower) && !has_explicit_code_execution_intent(&lower) {
        return TaskKind::Reasoning;
    }

    if contains_any(
        &lower,
        &[
            "python",
            "script",
            "code",
            "rust",
            "function",
            "refactor",
            "debug",
            "regex",
            "sql",
            "formula",
            "run_sandbox",
            "diagnostic script",
        ],
    ) {
        return TaskKind::Code;
    }

    TaskKind::Reasoning
}

fn is_visual_prompt(lower: &str) -> bool {
    contains_any(
        lower,
        &[
            "p&id",
            "p&id ",
            "pid drawing",
            "inspect image",
            "inspect scan",
            "inspect photo",
            "equipment photo",
            "nameplate",
            "gauge reading",
            "handwritten",
            "diagram",
        ],
    )
}

fn has_explicit_text_tool_request(lower: &str) -> bool {
    contains_any(
        lower,
        &[
            "kb_search",
            "read_file",
            "verify_calculation",
            "make_docx",
            "make_pptx",
            "make_xlsx",
        ],
    )
}

fn is_document_or_summary_prompt(lower: &str) -> bool {
    contains_any(
        lower,
        &[
            "make_docx",
            ".docx",
            "word memo",
            "word document",
            "word report",
            "docx memo",
            "make_pptx",
            ".pptx",
            "powerpoint",
            "slide deck",
            "briefing deck",
            "make_xlsx",
            ".xlsx",
            "spreadsheet",
            "excel workbook",
            "executive summary",
            "summarize",
            "summarise",
        ],
    )
}

fn has_explicit_code_execution_intent(lower: &str) -> bool {
    contains_any(
        lower,
        &[
            "run_sandbox",
            "write a python",
            "python script",
            "diagnostic script",
            "write a rust",
            "refactor",
        ],
    )
}

/// Resolve the target [`ModelEntry`] for a routed [`TaskKind`].
pub fn select_model_for_task(kind: TaskKind, registry: &ModelRegistry) -> Result<&ModelEntry> {
    registry.resolve(ModelRole::from(kind))
}

fn is_image_attachment(raw_path: &str) -> bool {
    Path::new(raw_path.trim())
        .extension()
        .and_then(|e| e.to_str())
        .is_some_and(|ext| {
            IMAGE_EXTENSIONS
                .iter()
                .any(|known| ext.eq_ignore_ascii_case(known))
        })
}

fn contains_any(haystack: &str, needles: &[&str]) -> bool {
    needles.iter().any(|needle| haystack.contains(needle))
}
