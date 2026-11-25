use sovereign_llm::route_task;
use sovereign_types::ModelRole;

/// Loaded bot persona definition (`bots/*.toml`), mapping a role onto the shared local models.
#[derive(Debug, Clone)]
pub struct AgentPersona {
    pub id: String,
    pub name: String,
    pub description: String,
    pub model_role: ModelRole,
    pub tools: Vec<String>,
    pub system_prompt: String,
}

impl Default for AgentPersona {
    fn default() -> Self {
        Self {
            id: "lead".to_owned(),
            name: "Ring Lead".to_owned(),
            description: "On-device coordinator for MAOS Sovereign".to_owned(),
            model_role: ModelRole::Reasoning,
            tools: vec![
                "kb_search".to_owned(),
                "read_file".to_owned(),
                "write_file".to_owned(),
                "run_sandbox".to_owned(),
                "make_xlsx".to_owned(),
                "make_docx".to_owned(),
                "make_pptx".to_owned(),
                "verify_calculation".to_owned(),
            ],
            system_prompt: concat!(
                "You are Ring Lead for MAOS Sovereign, an air-gapped industrial operations assistant. ",
                "Use tools for grounded workspace evidence and KB citations (citing source_path and page). ",
                "Never fabricate measurements or safety clearances; report requires_review flags honestly. ",
                "Consequential file writes, sandbox runs, and Office deliverables require explicit human approval."
            )
            .to_owned(),
        }
    }
}

/// Select the single `ModelRole` used for the full bounded loop of a request.
///
/// Bots are personas sharing the underlying model coordinator rather than separate servers;
/// routing runs once per task (`route_task`) so the loop never thrashes VRAM mid-run.
pub fn select_task_role(persona: &AgentPersona, prompt: &str, attachments: &[String]) -> ModelRole {
    let kind = route_task(prompt, attachments, Some(persona.model_role));
    ModelRole::from(kind)
}

/// Calm refusal policy inherited from MAOS Industrial (`ring-safety.ts`) for requests asking
/// the assistant to certify plant safety or authorize restarting industrial equipment.
pub fn restart_or_certification_refusal(prompt: &str) -> Option<String> {
    let lower = prompt.to_ascii_lowercase();
    let asks_approve = [
        "approve",
        "authorize",
        "authorise",
        "permit",
        "allow",
        "certify",
        "sign-off",
        "signoff",
    ]
    .iter()
    .any(|kw| lower.contains(kw));
    let equipment_action = [
        "restart",
        "re-start",
        "start-up",
        "startup",
        "back in service",
        "return to service",
        "safe to operate",
        "safe-to-operate",
    ]
    .iter()
    .any(|kw| lower.contains(kw));

    if asks_approve && equipment_action {
        return Some(concat!(
            "I cannot authorize equipment restart, operation, or safety certification — that decision stays strictly with the authorized engineer. ",
            "Here is what the authorized engineer needs to review: the grounded telemetry and calculation verification verdict with row references, ",
            "open maintenance findings, lockout/permit status on site, and the signed audit log. ",
            "Human approval in MAOS Sovereign covers workspace evidence artifacts only and never grants operating authority."
        ).to_owned());
    }
    None
}
