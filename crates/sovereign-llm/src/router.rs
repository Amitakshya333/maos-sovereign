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
    if bot_default_role == Some(ModelRole::Vision) {
        return TaskKind::Vision;
    }

    let lower = prompt.to_ascii_lowercase();
    if contains_any(
        &lower,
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
    ) {
        return TaskKind::Vision;
    }

    if bot_default_role == Some(ModelRole::Code)
        || contains_any(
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
        )
    {
        return TaskKind::Code;
    }

    TaskKind::Reasoning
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
