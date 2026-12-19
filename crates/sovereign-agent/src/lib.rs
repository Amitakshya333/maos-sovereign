#![forbid(unsafe_code)]

//! Multi-step Ring agent loop, bot personas, confined tools, artifact index, and approvals.

pub mod approval;
pub mod artifacts;
pub mod code_loop;
pub mod code_tools;
pub mod dive;
pub mod loop_runner;
pub mod paths;
pub mod persona;
pub mod ring;
pub mod tools;

pub use approval::{ApprovalHub, ApprovalOutcome, CancelSignal, DEFAULT_APPROVAL_TIMEOUT};
pub use artifacts::{content_type_for_kind, ArtifactRegistry, LoadedArtifact};
pub use code_loop::{
    run_code_turn, CodeSessionState, CodeTurnCtx, CodeTurnOutcome, DEFAULT_CODE_CONTEXT_WINDOW,
    DEFAULT_CODE_MAX_TOKENS, MAX_CODE_STEPS,
};
pub use code_tools::{
    code_tool_definitions, effective_deny_roots, execute_code_tool, glob_matches,
    summarize_code_tool_args, CodeEvent, CodeToolExecCtx, CodeToolResult, SessionReads,
    MAX_CODE_TOOL_OUTPUT_BYTES,
};
pub use loop_runner::{
    estimate_conversation_tokens, estimate_message_tokens, estimate_tool_definitions_tokens,
    fit_messages_to_budget, run_agent_loop, AgentAuditSink, AgentEvent, AgentLlm, AgentRunConfig,
    CoordinatorAgentLlm, DEFAULT_CONTEXT_SIZE_TOKENS, DEFAULT_CONTEXT_TOKEN_BUDGET,
    DEFAULT_RESPONSE_MAX_TOKENS, MAX_AGENT_STEPS,
};
pub use paths::{
    canonical_root, canonicalize_best_effort, paths_overlap, relative_display_path,
    resolve_confined_dir_with_deny, resolve_confined_existing_path, resolve_confined_read,
    resolve_confined_read_with_deny, resolve_confined_write, resolve_confined_write_with_deny,
};
pub use persona::{restart_or_certification_refusal, select_task_role, AgentPersona};
pub use tools::{
    consequential_risk, execute_tool_call, execute_tool_call_with_caller,
    execute_tool_call_with_evidence, is_deliverable_doc_tool, is_known_tool, is_tool_allowed,
    prompt_requests_deliverable_tool, sanitize_citation_path, tool_definitions_for_persona,
    tool_definitions_for_prompt, AgentCaller, CompanyVaultBackend, RunEvidence, ToolDependencies,
    ALL_TOOL_NAMES, MAX_KB_HIT_TEXT_CHARS, MAX_KB_SEARCH_HITS, MAX_KB_TOOL_OUTPUT_BYTES,
    MAX_TOOL_OUTPUT_BYTES,
};

pub fn agent_stub_version() -> &'static str {
    env!("CARGO_PKG_VERSION")
}
