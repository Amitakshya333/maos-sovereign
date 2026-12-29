use crate::approval::{ApprovalHub, ApprovalOutcome, CancelSignal};
use crate::artifacts::ArtifactRegistry;
use crate::loop_runner::{
    estimate_tool_definitions_tokens, fit_messages_to_budget, AgentAuditSink, AgentLlm,
};
use crate::ring::delegate::{
    budget_exceeded_report, child_tool_catalogue, eligible_delegation_bots,
    extract_facts_from_child_tool_result, format_skipped_mentions_note, has_group_intent,
    is_apology_or_refusal_only, is_non_retriable_child_error, match_explicit_delegation,
    parse_at_mentions, prompt_requests_write_or_send, wrap_untrusted_context_value,
    BudgetExceededContext, ChildBudget, CHILD_WALL_CLOCK_SECS, DEFAULT_DELEGATION_MAX_TOKENS,
    DEFAULT_MAX_DELEGATION_DEPTH, MAX_COWORKER_REPLIES, MAX_DELEGATIONS_PER_RUN,
    MIN_CHILD_CALL_BUDGET, REPORT_BUDGET_RESERVE,
};
use crate::tools::execute_tool_call_with_caller;
use crate::tools::AgentCaller;

type DelegationFuture<'a> =
    Pin<Box<dyn Future<Output = RingResult<(AgentReport, String)>> + Send + 'a>>;
use crate::ring::extract::DocExtractor;
use crate::ring::fsops::{self, undo_journal, UndoResult};
use crate::ring::llmcalls::{
    call_child_report_with_budget, call_plan, call_prose_with_layout, fill_args_with_budget,
    fill_args_with_run_handles, fill_slots, plan_child_with_budget, task_is_tool_echo,
    ExtraFillHandles, PlanEntry, ProsePromptLayout,
};
use crate::ring::mail::{
    extract_bare_email_from_header, neutralize_evidence_markers, verify_and_read_attachment_bytes,
    wrap_evidence, MailCaller, MailPolicyConfig, MailReader, MailTransport, OutgoingMail,
    ALLOWED_ATTACHMENT_EXTENSIONS, EVIDENCE_PREFIX, EVIDENCE_SUFFIX,
};
use crate::ring::memory::{
    build_memory_section_for_prompt, deterministic_checkpoint_fallback,
    format_memory_prompt_section, format_profile_prompt_section, generate_thread_checkpoint,
    matching_project_folder_dest, record_untainted_profile_signal, resolve_contact_words,
    retrieve_top_memory_rows_for_bot, retrieve_top_profile_rows, run_memory_capture,
    should_run_memory_capture, ContactResolution,
};
use crate::ring::persona::{build_cache_stable_system_prompt, RoleTemplateGlossary};
use crate::ring::policy::{
    collect_pins_from_slot_maps, ensure_pins_within_baseline, tier_for_recipe_step,
    validate_replanned_step, vpath_matches_pin,
};
use crate::ring::recipe::{
    render_args_map, render_string, Recipe, RecipeFinish, RecipeMatch, RecipeStepDef, SlotDef,
    TemplateCtx,
};
use crate::ring::roots::RingRoots;
use crate::ring::router::{
    detect_meta_control_intent, extract_prompt_source_roots, folder_mentions, loop_tool_catalogue,
    loose_tool_families_for_prompt, misses_named_destination, planner_use_catalogue, route,
    MetaControlAction, Route,
};
use crate::ring::store::RingStore;
use crate::ring::tools::{
    apply_with_artifacts, extract_artifact_or_doc_ref, find_tool, preview, preview_with_extra,
    preview_with_extract, recheck_and_prepare_edited_draft, DocToolCtx, ExtractRunCtx, MailToolCtx,
    PreparedAction, PreviewOutcome, RunControlKind, SchemaCtx, ToolRunCtx,
};
use crate::ring::types::{
    generate_prefixed_id, now_utc_rfc3339, AgentReport, AgentReportError, ApprovalId, AutoApprove,
    CaptureTriggerContext, DecisionExtras, DelegationId, DoneStatus, DraftRow, DraftStatus,
    EditPlanRequest, Effect, FileRecord, JournalId, JournalKind, JournalRow, JournalStatus,
    MemoryV2WriteResult, Plan, PlanId, PlanInstanceMeta, PlanPins, PlanSlotInfo, PlanSource,
    PlanStep, PlannedStepMeta, RingBotPersona, RingError, RingEvent, RingResult, RoutineRow,
    RoutineRunLocation, RunId, RunMode, RunRow, RunState, RunStatus, StepStatus, Taint, TaintLevel,
    TaintSource, ThreadCheckpoint, ThreadDocRow, Tier, UpsertThreadDocInput, VPath,
    CAPTURE_IDLE_MIN_TURNS, CAPTURE_IDLE_SECS, CHECKPOINT_TOTAL_CAP_CHARS,
    DEFAULT_MEMORY_CAP_CHARS,
};
use crate::ring::verify::{
    build_factual_evidence, build_run_evidence, check_numerals, check_numerals_with_prompt,
    replace_unsupported_sentences, replace_unsupported_spans, substitute_facts, VerifierReport,
    UNVERIFIED_PROSE_FALLBACK,
};
use crate::ring::FileHost;
use crate::tools::ToolDependencies;
use chrono::{Duration as ChronoDuration, Local, Utc};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use sovereign_llm::{CompletionOptions, ToolDefinition};
use sovereign_safety::{canonical_json, redact_value};
use sovereign_types::{
    ApprovalRequest, ChatMessage, ChatRole, ModelRole, SovereignError, ToolCall,
};
use std::collections::{BTreeMap, HashMap, HashSet};
use std::future::Future;
use std::path::{Path, PathBuf};
use std::pin::Pin;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use tokio::sync::{broadcast, mpsc, Notify};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum RingExecutorMode {
    #[default]
    Planner,
    Loop,
}

#[derive(Debug, Clone)]
pub struct RingRuntimeConfig {
    pub approval_timeout_secs: u64,
    pub undo_retention_days: u32,
    pub max_plan_steps: usize,
    pub max_delegation_depth: usize,
    pub delegation_max_tokens: u32,
    pub delegation_timeout_secs: u64,
    pub default_model_name: String,
    pub executor: RingExecutorMode,
}

impl Default for RingRuntimeConfig {
    fn default() -> Self {
        Self {
            approval_timeout_secs: 300,
            undo_retention_days: 14,
            max_plan_steps: 8,
            max_delegation_depth: DEFAULT_MAX_DELEGATION_DEPTH,
            delegation_max_tokens: DEFAULT_DELEGATION_MAX_TOKENS,
            delegation_timeout_secs: CHILD_WALL_CLOCK_SECS,
            default_model_name: "qwen2.5-7b-instruct".to_owned(),
            executor: RingExecutorMode::Planner,
        }
    }
}

const MAX_LOOP_TOOL_TURNS: usize = 16;
/// Prompt budget for one loop turn: the 8192-token window minus the 1024-token answer.
const LOOP_PROMPT_BUDGET: usize = 7000;
/// Bad calls (unknown tool, exact repeat) the model may correct before it must answer.
const MAX_LOOP_CORRECTIONS: u8 = 2;
/// Earlier turns given to the model as real messages.
const LOOP_HISTORY_TURNS: usize = 6;

const NATIVE_LOOP_RULES: &str = "You work for the user on their own computer, and you decide yourself how to do the job.
- If you can answer from the conversation or general knowledge (writing, explaining, planning, chatting), just answer. Do not call a tool for that. Never refuse an ordinary request.
- If the job needs a file, a folder, company data or an action, use the tools: one call per turn, then look at the result and choose the next step. Keep going until the job is really done. Do not describe what you would do; do it.
- If a tool fails, read the error and try another way: search for the file by name, use the path the search returned, or use another tool. Ask the user only after that, with one clear question.
- Never do arithmetic on a table yourself: calc_table gives exact totals, averages and differences.
- Paths look like documents:/name.pdf, downloads:/, desktop:/ and workspace:/. If you do not know where a file is, use search_files with part of its name.
- When asked to write an email, letter or message, write the full text in your answer. Make a file only if the user asks for one, and send only if the user asks to send.
- Say only what tool results or the conversation show. Never invent file contents, names, numbers or finished actions.
- Actions that change things ask the user for approval on their own. Do not ask first in text.
- End with a short answer in plain words: the result, and where any new file is. No tool names, ids or JSON.";

/// Everyday tools every coworker has when the user talks to it directly.
/// Writes still go through the approval tiers.
const AGENT_CORE_TOOLS: &[&str] = &[
    "search_files",
    "list_dir",
    "read_document",
    "calc_table",
    "kb_search",
    "make_docx",
    "make_xlsx",
    "make_dir",
    "move_files",
    "copy_files",
    "memory_save",
];
const LEAD_EXTRA_TOOLS: &[&str] = &[
    "read_note",
    "rename_files",
    "trash_files",
    "undo_last",
    "contacts_lookup",
    "email_draft",
];
const AGENT_MAX_TOOLS: usize = 18;
/// Tools whose result can be the source of a document.
const SOURCE_TOOLS: &[&str] = &[
    "read_document",
    "read_note",
    "calc_table",
    "extract_table",
    "extract_fields",
    "email_read",
    "ask_agent",
];
const VAULT_TOOLS: &[&str] = &[
    "read_note",
    "company_search",
    "series_query",
    "facts_at",
    "entity_history",
    "brief_ask",
    "compare_periods",
];

struct NativeLoopState {
    tools: Vec<ToolDefinition>,
    messages: Vec<ChatMessage>,
    tool_turns: usize,
    malformed_retry_used: bool,
    previous_call: Option<(String, String)>,
    pending_call_id: Option<String>,
    last_failure: Option<String>,
    last_error_key: Option<(String, String)>,
    last_error_repeats: u8,
    locator_nudge_used: bool,
    executed_tools: Vec<String>,
    last_locator_file: Option<String>,
    /// Coworker doing the work; owns the steps and the reply.
    bot_id: String,
    /// Stream answer text to the client as it is generated.
    stream: bool,
    corrections: u8,
    /// Set when the loop was told to stop using tools and answer.
    wrap_up: Option<String>,
    /// How many messages were there before the loop began.
    opening_len: usize,
    asked_other_route: bool,
    asked_figures: bool,
    asked_source: bool,
    /// The latest search found nothing.
    found_nothing: bool,
    /// The request being worked on, repeated in nudges so trimming can never lose it.
    task: String,
}

enum NativeLoopTurn {
    Tool(ToolCall),
    Prose(String),
    Stop(String),
    Cancelled,
}

fn first_locator_path(output: &Value) -> Option<String> {
    let arr = output
        .get("files")
        .or_else(|| output.get("entries"))
        .and_then(Value::as_array)?;
    arr.first().and_then(|item| {
        item.get("path")
            .or_else(|| item.get("name"))
            .and_then(Value::as_str)
            .map(str::to_owned)
    })
}

fn prompt_wants_content_answer(prompt: &str) -> bool {
    let lower = prompt.to_ascii_lowercase();
    [
        "summarize",
        "summarise",
        "summary",
        "explain",
        "analy",
        "answer",
        "read",
        "extract",
        "bullet",
        "tell me",
        "what is",
        "what's",
        "how many",
        "how much",
        "break down",
        "overview",
        "key points",
    ]
    .iter()
    .any(|kw| lower.contains(kw))
}

fn prompt_asks_for_directory_listing(prompt: &str) -> bool {
    let lower = prompt.to_ascii_lowercase();
    lower.contains("what files")
        || lower.contains("files are there")
        || (lower.contains("list ") && lower.contains(" instead"))
}

fn needs_locator_read_nudge(prompt: &str, native: &NativeLoopState) -> Option<String> {
    if native.locator_nudge_used
        || prompt_asks_for_directory_listing(prompt)
        || !prompt_wants_content_answer(prompt)
    {
        return None;
    }
    let last_is_locator = native
        .executed_tools
        .last()
        .is_some_and(|t| matches!(t.as_str(), "search_files" | "list_dir"));
    let already_read_content = native.executed_tools.iter().any(|t| {
        matches!(
            t.as_str(),
            "read_document" | "read_email" | "read_note" | "kb_search" | "search_documents"
        )
    });
    if !last_is_locator || already_read_content {
        return None;
    }
    let target = native
        .last_locator_file
        .as_deref()
        .unwrap_or("the matching file");
    Some(format!(
        "You found {target}. Now read it with read_document and answer the user's request."
    ))
}

/// Phase 4 S2 deterministic zero-LLM summary applies to action tasks (move/copy/create/send)
/// and already-synthesized delegated reports; content reads and explain/summarize prompts must
/// synthesize via `call_verified_prose`.
fn should_use_deterministic_loop_summary(
    prompt: &str,
    plan: &Plan,
    _state: &RunState,
    needs_prose: bool,
) -> bool {
    if !needs_prose {
        return true;
    }
    let has_delegation_only =
        !plan.steps.is_empty() && plan.steps.iter().all(|s| s.tool == "ask_agent");
    if has_delegation_only {
        return true;
    }
    let has_action_step = plan
        .steps
        .iter()
        .any(|s| matches!(s.effect, Effect::LocalWrite | Effect::Send));
    if has_action_step && !prompt_wants_content_answer(prompt) {
        return true;
    }
    let has_content_read_step = plan.steps.iter().any(|s| {
        matches!(
            s.tool.as_str(),
            "read_document"
                | "read_email"
                | "read_note"
                | "kb_search"
                | "search_documents"
                | "search_emails"
                | "search_files"
                | "list_dir"
        )
    });
    if has_content_read_step || prompt_wants_content_answer(prompt) {
        return false;
    }
    has_action_step
}

fn sanitize_native_loop_schema(value: &mut Value) {
    match value {
        Value::Object(map) => {
            if let Some(Value::Array(items)) = map.get("enum") {
                if items.is_empty() {
                    map.remove("enum");
                    map.entry("type".to_owned())
                        .or_insert_with(|| Value::String("string".to_owned()));
                }
            }
            for child in map.values_mut() {
                sanitize_native_loop_schema(child);
            }
        }
        Value::Array(items) => {
            for child in items {
                sanitize_native_loop_schema(child);
            }
        }
        _ => {}
    }
}

fn native_loop_tool_definitions(
    catalogue: &[String],
    candidates: &[String],
    recipes: &[Recipe],
) -> Vec<ToolDefinition> {
    let mut names = Vec::new();
    for entry in catalogue {
        if find_tool(entry).is_some() && !names.contains(entry) {
            names.push(entry.clone());
        }
    }
    for candidate in candidates {
        if let Some(recipe) = recipes
            .iter()
            .find(|recipe| recipe.valid && &recipe.id == candidate)
        {
            for step in &recipe.steps {
                if find_tool(&step.tool).is_some() && !names.contains(&step.tool) {
                    names.push(step.tool.clone());
                }
            }
        }
    }
    names
        .into_iter()
        .filter_map(|name| {
            let spec = find_tool(&name)?;
            let mut schema = (spec.schema)(&SchemaCtx::new());
            sanitize_native_loop_schema(&mut schema);
            Some(ToolDefinition::function(
                spec.name,
                crate::ring::llmcalls::tool_description(spec.name),
                schema,
            ))
        })
        .collect()
}

fn mask_tool_argument_leaves(value: &Value) -> Value {
    match value {
        Value::Object(map) => Value::Object(
            map.iter()
                .map(|(key, value)| (key.clone(), mask_tool_argument_leaves(value)))
                .collect(),
        ),
        Value::Array(items) => Value::Array(items.iter().map(mask_tool_argument_leaves).collect()),
        _ => json!("[REDACTED]"),
    }
}

fn normalize_route_decision(decision: Route) -> Route {
    match decision {
        Route::Recipe(id) if id.trim().eq_ignore_ascii_case("freeform") => {
            Route::Planner(Vec::new())
        }
        other => other,
    }
}

/// Returns `true` when the exact same `(tool_name, error_code)` has failed three times
/// in a row, signaling the loop to stop using tools and answer with what it has.
fn record_native_error_repeat(
    last_key: &mut Option<(String, String)>,
    repeats: &mut u8,
    tool_name: &str,
    error_code: &str,
) -> bool {
    let key = (tool_name.to_owned(), error_code.to_owned());
    if last_key.as_ref() == Some(&key) {
        *repeats = repeats.saturating_add(1);
    } else {
        *last_key = Some(key);
        *repeats = 1;
    }
    *repeats >= 3
}

fn native_loop_error_feedback(tool_name: &str, args: &Value, code: &str, message: &str) -> String {
    if tool_name == "list_dir" && message.contains("not a directory") {
        if let Some(parent) = args.get("path").and_then(Value::as_str).and_then(|path| {
            path.rsplit_once('/')
                .map(|(parent, _)| format!("{parent}/"))
        }) {
            return format!("{message}; repair_hint: pass folder '{parent}' instead of a file.");
        }
    }
    if code == "root_unavailable" && (message.contains("'artifact'") || message.contains("'artifacts'")) {
        return format!(
            "{message}; repair_hint: expected an exact artifact:/<id> or run artifact filename, not an OS root."
        );
    }
    if code == "extract_unsupported" || message.contains("unsupported extension") {
        return format!(
            "{message}; repair_hint: read_document accepts PDF/DOCX/XLSX/CSV/MD/TXT/images and allowlisted UTF-8 code files (.rs/.ts/.tsx/.js/.py/.toml/.json/.yaml/.yml)."
        );
    }
    if tool_name == "read_document" && message.contains("cannot access workspace file") {
        return format!(
            "{message}; repair_hint: if this is a Company Vault note path, call read_note instead or pass a valid virtual root:/path."
        );
    }
    match code {
        "invalid_input" => format!(
            "{message}; repair_hint: fix argument format or handle before retrying once (do not repeat identical call)."
        ),
        "not_found" => format!(
            "{message}; repair_hint: locate the exact handle/path via search_files or list_dir before retrying."
        ),
        "pin_violation" | "policy_denied" => format!(
            "{message}; repair_hint: this target is blocked by policy/pins — do not retry it."
        ),
        _ => message.to_owned(),
    }
}

/// Resolves the [`AgentCaller`] (groups + clearances) for persisted/background runs (CW-11).
pub trait CallerResolver: Send + Sync {
    fn resolve_caller(&self, user_id: &str) -> Option<AgentCaller>;
}

#[derive(Debug, Clone, Default)]
pub struct StartRun {
    pub prompt: String,
    pub attachments: Vec<String>,
    pub mode: RunMode,
    pub auto_approve: AutoApprove,
    pub user_id: String,
    pub client: String,
    pub thread_id: Option<String>,
    pub model_id: Option<String>,
    pub enable_thinking: bool,
    pub bot_id: Option<String>,
    pub caller: Option<AgentCaller>,
}

struct RingRunLlmAdapter {
    inner: Arc<dyn AgentLlm>,
    runtime: Arc<RingRuntime>,
    run_id: String,
    model_id: Option<String>,
    enable_thinking: bool,
}

#[async_trait::async_trait]
impl AgentLlm for RingRunLlmAdapter {
    async fn stream_completion(
        &self,
        role: ModelRole,
        messages: Vec<ChatMessage>,
        mut opts: sovereign_llm::CompletionOptions,
        delta_tx: mpsc::UnboundedSender<String>,
    ) -> sovereign_types::Result<sovereign_llm::CompletionResponse> {
        if opts.caller.is_none() {
            opts.caller = Some(format!("ring:{}", self.run_id));
        }
        let is_prose_call = opts.json_schema.is_none();
        if is_prose_call && self.enable_thinking {
            opts.enable_thinking = Some(true);
            let (think_tx, mut think_rx) = mpsc::unbounded_channel::<String>();
            let rt = Arc::clone(&self.runtime);
            let run_id = self.run_id.clone();
            let forwarder = tokio::spawn(async move {
                let mut buf = String::new();
                while let Some(chunk) = think_rx.recv().await {
                    buf.push_str(&chunk);
                    while let Some(pos) = buf.find('\n') {
                        let line = buf[..pos].trim().to_owned();
                        buf.drain(..=pos);
                        if !line.is_empty() {
                            rt.emit_thinking(&run_id, "prose", "step", &line);
                        }
                    }
                    if buf.len() >= 180 {
                        let split_at = buf[..180]
                            .rfind(char::is_whitespace)
                            .filter(|&i| i >= 40)
                            .unwrap_or(180);
                        let part = buf[..split_at].trim().to_owned();
                        buf.drain(..split_at);
                        if !part.is_empty() {
                            rt.emit_thinking(&run_id, "prose", "step", &part);
                        }
                    }
                }
                let rem = buf.trim().to_owned();
                if !rem.is_empty() {
                    rt.emit_thinking(&run_id, "prose", "step", &rem);
                }
            });
            let res = self
                .inner
                .stream_completion_with_options(
                    role,
                    self.model_id.as_deref(),
                    messages,
                    opts,
                    delta_tx,
                    Some(think_tx),
                )
                .await;
            let _ = forwarder.await;
            res
        } else {
            if !is_prose_call {
                opts.enable_thinking = Some(false);
            }
            self.inner
                .stream_completion_with_options(
                    role,
                    self.model_id.as_deref(),
                    messages,
                    opts,
                    delta_tx,
                    None,
                )
                .await
        }
    }
}

struct QueuedSendHandle {
    run_id: String,
    draft_id: String,
    notify: Arc<Notify>,
    cancelled_reason: Arc<Mutex<Option<String>>>,
}

type EditPlanHook = Arc<dyn Fn(&str) + Send + Sync>;

#[derive(Clone)]
struct LivePlanState {
    plan: Plan,
    slots: BTreeMap<String, BTreeMap<String, Value>>,
    instances: Vec<PlanInstanceMeta>,
    step_meta: BTreeMap<String, PlannedStepMeta>,
    extra_pins: PlanPins,
    removed_steps: HashSet<String>,
    plan_version: u64,
}

pub struct RingRuntime {
    pub store: Arc<RingStore>,
    pub host: Arc<dyn FileHost>,
    pub roots: Arc<RingRoots>,
    pub quarantine_dir: PathBuf,
    pub recipes: Vec<Recipe>,
    pub llm: Arc<dyn AgentLlm>,
    pub approvals: Arc<ApprovalHub>,
    pub audit: Arc<dyn AgentAuditSink>,
    pub config: RingRuntimeConfig,
    pub mail_config: MailPolicyConfig,
    pub mail_transport: Option<Arc<dyn MailTransport>>,
    pub mail_reader: Option<Arc<dyn MailReader>>,
    pub artifacts: Option<Arc<ArtifactRegistry>>,
    pub extractor: Option<Arc<dyn DocExtractor>>,
    pub tool_deps: Option<Arc<ToolDependencies>>,
    pub caller_resolver: Option<Arc<dyn CallerResolver>>,
    pub personas: Vec<RingBotPersona>,
    /// Optional domain glossary used to specialize role templates
    /// (`{org_kind}`, `{entity_singular}`, `{entity_plural}`); `None` keeps the
    /// neutral fallback words.
    pub domain_glossary: Option<RoleTemplateGlossary>,
    broadcasters: Mutex<HashMap<String, broadcast::Sender<RingEvent>>>,
    cancel_signals: Mutex<HashMap<String, CancelSignal>>,
    decision_extras: Mutex<HashMap<String, DecisionExtras>>,
    queued_sends: Mutex<HashMap<String, QueuedSendHandle>>,
    live_runs: Mutex<HashMap<String, Arc<Mutex<LivePlanState>>>>,
    edit_before_commit_hook: Mutex<Option<EditPlanHook>>,
    steer_notes: Mutex<HashMap<String, Vec<String>>>,
    run_llms: Mutex<HashMap<String, Arc<dyn AgentLlm>>>,
    callers_by_run: Mutex<HashMap<String, AgentCaller>>,
    maintenance_task: Mutex<Option<tokio::task::JoinHandle<()>>>,
    post_run_tasks: Mutex<Vec<tokio::task::JoinHandle<()>>>,
    /// Fires with the run id whenever any run starts or ends.
    pub runs_changed: broadcast::Sender<String>,
}

impl Drop for RingRuntime {
    fn drop(&mut self) {
        if let Ok(mut g) = self.maintenance_task.lock() {
            if let Some(handle) = g.take() {
                handle.abort();
            }
        }
        if let Ok(mut g) = self.post_run_tasks.lock() {
            for handle in g.drain(..) {
                handle.abort();
            }
        }
    }
}

impl RingRuntime {
    #[allow(clippy::too_many_arguments)]
    pub fn new(
        store: Arc<RingStore>,
        host: Arc<dyn FileHost>,
        roots: Arc<RingRoots>,
        quarantine_dir: PathBuf,
        recipes: Vec<Recipe>,
        llm: Arc<dyn AgentLlm>,
        approvals: Arc<ApprovalHub>,
        audit: Arc<dyn AgentAuditSink>,
        config: RingRuntimeConfig,
    ) -> Self {
        Self {
            store,
            host,
            roots,
            quarantine_dir,
            recipes,
            llm,
            approvals,
            audit,
            config,
            mail_config: MailPolicyConfig::default(),
            mail_transport: None,
            mail_reader: None,
            artifacts: None,
            extractor: None,
            tool_deps: None,
            caller_resolver: None,
            personas: Vec::new(),
            domain_glossary: None,
            broadcasters: Mutex::new(HashMap::new()),
            cancel_signals: Mutex::new(HashMap::new()),
            decision_extras: Mutex::new(HashMap::new()),
            queued_sends: Mutex::new(HashMap::new()),
            live_runs: Mutex::new(HashMap::new()),
            edit_before_commit_hook: Mutex::new(None),
            steer_notes: Mutex::new(HashMap::new()),
            run_llms: Mutex::new(HashMap::new()),
            callers_by_run: Mutex::new(HashMap::new()),
            maintenance_task: Mutex::new(None),
            post_run_tasks: Mutex::new(Vec::new()),
            runs_changed: broadcast::channel(64).0,
        }
    }

    /// Await and drain all background post-run checkpoint/memory tasks (useful for tests after `done`).
    pub async fn flush_post_run_tasks(&self) {
        let handles: Vec<tokio::task::JoinHandle<()>> = {
            let Ok(mut guard) = self.post_run_tasks.lock() else {
                return;
            };
            std::mem::take(&mut *guard)
        };
        for h in handles {
            let _ = h.await;
        }
    }

    /// Test-only hook invoked inside [`Self::edit_plan`] right after audit/DB persist and
    /// before reacquiring the live plan mutex for the versioned commit check.
    #[doc(hidden)]
    pub fn set_edit_before_commit_hook(&self, hook: Option<EditPlanHook>) {
        if let Ok(mut g) = self.edit_before_commit_hook.lock() {
            *g = hook;
        }
    }

    pub fn with_mail(
        mut self,
        mail_config: MailPolicyConfig,
        mail_transport: Option<Arc<dyn MailTransport>>,
        mail_reader: Option<Arc<dyn MailReader>>,
    ) -> Self {
        self.mail_config = mail_config;
        self.mail_transport = mail_transport;
        self.mail_reader = mail_reader;
        self
    }

    pub fn with_artifacts(mut self, artifacts: Arc<ArtifactRegistry>) -> Self {
        self.artifacts = Some(artifacts);
        self
    }

    pub fn with_extractor(mut self, extractor: Arc<dyn DocExtractor>) -> Self {
        self.extractor = Some(extractor);
        self
    }

    pub fn with_tool_deps(mut self, tool_deps: Arc<ToolDependencies>) -> Self {
        self.tool_deps = Some(tool_deps);
        self
    }

    pub fn with_caller_resolver(mut self, resolver: Arc<dyn CallerResolver>) -> Self {
        self.caller_resolver = Some(resolver);
        self
    }

    pub fn with_personas(mut self, personas: Vec<RingBotPersona>) -> Self {
        self.personas = personas;
        self
    }

    pub fn with_domain_glossary(mut self, glossary: RoleTemplateGlossary) -> Self {
        self.domain_glossary = Some(glossary);
        self
    }

    pub async fn startup(&self) -> RingResult<()> {
        let interrupted_ids = self.store.mark_interrupted_on_startup()?;
        for run_id in interrupted_ids {
            if let Some(run) = self.store.get_run(&run_id)? {
                self.record_raw_audit(json!({
                    "kind": "ring_run_interrupted",
                    "run_id": run.run_id,
                    "user": run.user_id,
                    "client": run.client,
                }))?;
            }
        }
        let cancelled_drafts = self.store.cancel_queued_drafts_on_startup()?;
        for draft in cancelled_drafts {
            self.record_raw_audit(json!({
                "kind": "ring_mail_cancelled",
                "run_id": draft.run_id,
                "user": draft.user_id,
                "client": "daemon",
                "draft_id": draft.draft_id,
                "reason": "daemon_restart",
            }))?;
        }
        let failed_sending = self.store.fail_sending_drafts_on_startup()?;
        for draft in failed_sending {
            self.record_raw_audit(json!({
                "kind": "ring_mail_failed",
                "run_id": draft.run_id,
                "user": draft.user_id,
                "client": "daemon",
                "draft_id": draft.draft_id,
                "reason": "daemon_restart_while_sending",
            }))?;
        }
        fsops::reconcile_after_crash(self.host.as_ref(), &self.store, &self.quarantine_dir).await?;
        fsops::purge_expired(
            &self.store,
            &self.quarantine_dir,
            self.config.undo_retention_days,
        )
        .await?;
        let now = now_utc_rfc3339();
        if let Err(err) = self.store.expire_due_cards(&now) {
            tracing::warn!(error = %err, "startup expire_due_cards failed");
        }
        if let Ok(users) = self.store.list_distinct_memory_users() {
            for uid in users {
                if let Err(err) = self.store.tidy_memory(&uid, &now) {
                    tracing::warn!(user = %uid, error = %err, "startup tidy_memory failed");
                }
            }
        }
        if tokio::runtime::Handle::try_current().is_ok() {
            if let Ok(mut guard) = self.maintenance_task.lock() {
                if guard.is_none() {
                    let store = Arc::clone(&self.store);
                    let llm = Arc::clone(&self.llm);
                    let approvals = Arc::clone(&self.approvals);
                    let personas = self.personas.clone();
                    let handle = tokio::spawn(async move {
                        let start = tokio::time::Instant::now() + Duration::from_secs(60);
                        let mut interval = tokio::time::interval_at(start, Duration::from_secs(60));
                        loop {
                            interval.tick().await;
                            let tick_now = now_utc_rfc3339();
                            let _ = run_maintenance_tick_parts(
                                &store,
                                llm.as_ref(),
                                Some(&approvals),
                                &personas,
                                &tick_now,
                            )
                            .await;
                        }
                    });
                    *guard = Some(handle);
                }
            }
        }
        Ok(())
    }

    pub fn set_decision_extras(&self, approval_id: &str, extras: DecisionExtras) {
        if let Ok(mut guard) = self.decision_extras.lock() {
            guard.insert(approval_id.to_owned(), extras);
        }
    }

    fn take_decision_extras(&self, approval_id: &str) -> DecisionExtras {
        self.decision_extras
            .lock()
            .ok()
            .and_then(|mut g| g.remove(approval_id))
            .unwrap_or_default()
    }

    pub fn start_run(self: &Arc<Self>, req: StartRun) -> RingResult<String> {
        let prompt = req.prompt.trim().to_owned();
        if prompt.is_empty() || prompt.chars().count() > 4000 {
            return Err(RingError::invalid_input(
                "prompt must be 1..=4000 characters",
            ));
        }

        let run_id = RunId::new().0;
        let now = now_utc_rfc3339();
        let state_json = serde_json::to_string(&RunState {
            model_used: self.config.default_model_name.clone(),
            user_attachments: req.attachments.clone(),
            ..RunState::default()
        })
        .map_err(|e| RingError::internal(format!("failed serializing initial state: {e}")))?;

        let row = RunRow {
            run_id: run_id.clone(),
            user_id: req.user_id.clone(),
            client: req.client.clone(),
            prompt: prompt.clone(),
            mode: req.mode,
            auto_approve: req.auto_approve,
            status: RunStatus::Running,
            route_kind: None,
            recipe_id: None,
            parent_run_id: None,
            depth: 0,
            plan_json: None,
            state_json: Some(state_json),
            summary: None,
            created_at: now.clone(),
            updated_at: now,
            finished_at: None,
            thread_id: req.thread_id.clone(),
            turn_index: 0,
            thinking_summary: None,
        };
        let (resolved_tid, _) = self.store.insert_run_in_thread_atomic(&row)?;

        let cancel = CancelSignal::new();
        let (btx, _) = broadcast::channel(256);
        self.register_run_channels(&run_id, btx, cancel.clone());
        let resolved_caller = req.caller.clone().or_else(|| {
            self.caller_resolver
                .as_ref()
                .and_then(|r| r.resolve_caller(&req.user_id))
        });
        if let Some(ref c) = resolved_caller {
            if let Ok(mut g) = self.callers_by_run.lock() {
                g.insert(run_id.clone(), c.clone());
            }
        }

        let rt = Arc::clone(self);
        let spawned_id = run_id.clone();
        let normalized_req = StartRun {
            prompt,
            thread_id: Some(resolved_tid),
            ..req
        };
        tokio::spawn(async move {
            rt.execute_run(spawned_id, normalized_req, cancel, false)
                .await;
        });

        Ok(run_id)
    }

    pub(crate) fn background_llm(&self) -> Arc<dyn AgentLlm> {
        self.llm
            .as_background_llm()
            .unwrap_or_else(|| Arc::clone(&self.llm))
    }

    pub(crate) async fn run_routine_recipe_and_await(
        self: &Arc<Self>,
        routine: &RoutineRow,
        routine_run_id: &str,
        now_rfc3339: &str,
    ) -> RingResult<(String, String)> {
        let mut init_slots: BTreeMap<String, BTreeMap<String, Value>> = BTreeMap::new();
        if let Ok(Value::Object(obj)) = serde_json::from_str::<Value>(&routine.slots_json) {
            let mut slot_map = BTreeMap::new();
            for (k, v) in obj {
                slot_map.insert(k, v);
            }
            if !slot_map.is_empty() {
                init_slots.insert("a".to_owned(), slot_map);
            }
        }
        let init_state = RunState {
            model_used: self.config.default_model_name.clone(),
            slots: init_slots,
            ..RunState::default()
        };
        let state_json = serde_json::to_string(&init_state)
            .map_err(|e| RingError::internal(format!("failed serializing routine state: {e}")))?;

        let eff_thread = if routine.run_location == RoutineRunLocation::Thread {
            routine.thread_id.clone()
        } else {
            None
        };
        let run_id = RunId::new().0;
        let row = RunRow {
            run_id: run_id.clone(),
            user_id: routine.user_id.clone(),
            client: "routine".to_owned(),
            prompt: routine.title_sentence.clone(),
            mode: RunMode::Run,
            auto_approve: AutoApprove::None,
            status: RunStatus::Running,
            route_kind: Some("routine".to_owned()),
            recipe_id: Some(routine.recipe_id.clone()),
            parent_run_id: None,
            depth: 0,
            plan_json: None,
            state_json: Some(state_json),
            summary: None,
            thread_id: eff_thread.clone(),
            turn_index: 0,
            thinking_summary: None,
            created_at: now_rfc3339.to_owned(),
            updated_at: now_rfc3339.to_owned(),
            finished_at: None,
        };
        self.store.insert_run(&row)?;
        self.store.update_routine_run(
            routine_run_id,
            Some(&run_id),
            None,
            None,
            None,
            None,
            None,
            None,
            None,
        )?;

        let cancel = CancelSignal::new();
        let (btx, _) = broadcast::channel(256);
        self.register_run_channels(&run_id, btx, cancel.clone());
        let bg_adapter: Arc<dyn AgentLlm> = Arc::new(RingRunLlmAdapter {
            inner: self.background_llm(),
            runtime: Arc::clone(self),
            run_id: run_id.clone(),
            model_id: None,
            enable_thinking: false,
        });
        if let Ok(mut g) = self.run_llms.lock() {
            g.insert(run_id.clone(), bg_adapter);
        }

        let req = StartRun {
            prompt: routine.title_sentence.clone(),
            attachments: Vec::new(),
            mode: RunMode::Run,
            auto_approve: AutoApprove::None,
            user_id: routine.user_id.clone(),
            client: "routine".to_owned(),
            thread_id: eff_thread,
            model_id: None,
            enable_thinking: false,
            bot_id: None,
            caller: None,
        };
        let exec_res = self
            .execute_run_inner(&run_id, &req, &cancel, false, Instant::now())
            .await;
        if let Err(ref err) = exec_res {
            if let Err(fail_err) = self.fail_run(&run_id, err.code, &err.message) {
                tracing::error!(
                    run_id = %run_id,
                    run_err = %err,
                    fail_err = %fail_err,
                    "routine fail_run failed"
                );
            }
        }
        if let Ok(mut g) = self.steer_notes.lock() {
            g.remove(&run_id);
        }
        self.cleanup_run_channels(&run_id);
        exec_res?;

        let final_run = self.store.get_run(&run_id)?;
        match final_run {
            Some(r) if r.status == RunStatus::Completed => {
                Ok((run_id, r.summary.unwrap_or_default()))
            }
            Some(r) if r.status == RunStatus::Cancelled => {
                Err(RingError::new("cancelled", "routine run cancelled"))
            }
            Some(r) => Err(RingError::new(
                "routine_run_failed",
                r.summary
                    .unwrap_or_else(|| format!("routine ended with status {}", r.status.as_str())),
            )),
            None => Err(RingError::internal("routine run record vanished")),
        }
    }

    pub fn resume(self: &Arc<Self>, run_id: &str, user_id: &str) -> RingResult<()> {
        let run = self.store.get_run(run_id)?.ok_or_else(|| {
            RingError::not_found("run_not_found", format!("run '{run_id}' not found"))
        })?;
        if run.user_id != user_id {
            return Err(RingError::policy_denied("run belongs to another user"));
        }
        if run.status != RunStatus::Interrupted {
            return Err(RingError::new(
                "not_resumable",
                format!(
                    "run '{run_id}' status is '{}' (expected 'interrupted')",
                    run.status.as_str()
                ),
            ));
        }
        if let Some(ref tid) = run.thread_id {
            if let Some(active) = self.store.find_active_run_in_thread(user_id, tid)? {
                return Err(RingError::new(
                    "run_active",
                    format!("active run '{}' in thread '{tid}'", active.run_id),
                ));
            }
        } else if let Some(active) = self.store.find_active_run_for_user(user_id)? {
            return Err(RingError::new(
                "run_active",
                format!("active run '{}'", active.run_id),
            ));
        }

        self.audit
            .record_event(json!({
                "kind": "ring_run_resumed",
                "run_id": run.run_id,
                "user": run.user_id,
                "client": run.client,
            }))
            .map_err(RingError::from)?;

        self.store
            .update_run_status(run_id, RunStatus::Running, None, None)?;

        let cancel = CancelSignal::new();
        let (btx, _) = broadcast::channel(256);
        self.register_run_channels(run_id, btx, cancel.clone());

        let req = StartRun {
            prompt: run.prompt,
            attachments: Vec::new(),
            mode: run.mode,
            auto_approve: run.auto_approve,
            user_id: run.user_id,
            client: run.client,
            thread_id: run.thread_id,
            ..StartRun::default()
        };
        let rt = Arc::clone(self);
        let owned_id = run_id.to_owned();
        tokio::spawn(async move {
            rt.execute_run(owned_id, req, cancel, true).await;
        });

        Ok(())
    }

    pub fn cancel(&self, run_id: &str, user_id: &str) -> RingResult<()> {
        let run = self.store.get_run(run_id)?.ok_or_else(|| {
            RingError::not_found("run_not_found", format!("run '{run_id}' not found"))
        })?;
        if run.user_id != user_id {
            return Err(RingError::policy_denied("run belongs to another user"));
        }
        if matches!(
            run.status,
            RunStatus::Completed | RunStatus::Partial | RunStatus::Failed | RunStatus::Cancelled
        ) {
            return Err(RingError::new(
                "run_finished",
                format!("run '{run_id}' is already finished"),
            ));
        }

        self.cancel_queued_sends_for_run(run_id, &run.user_id, &run.client, "run_cancelled")?;
        let _ = self.store.deactivate_pending_cards_for_run(run_id);

        if let Ok(guard) = self.cancel_signals.lock() {
            if let Some(sig) = guard.get(run_id) {
                sig.cancel();
                return Ok(());
            }
        }

        // Interrupted run not currently running on a task: mark cancelled directly.
        self.audit
            .record_event(json!({
                "kind": "ring_run_cancelled",
                "run_id": run.run_id,
                "user": run.user_id,
                "client": run.client,
            }))
            .map_err(RingError::from)?;
        self.store.update_run_status(
            run_id,
            RunStatus::Cancelled,
            Some("Run cancelled."),
            Some(&now_utc_rfc3339()),
        )?;
        Ok(())
    }

    /// Out-of-band steering control (`CONTRACTS_V2` §1.2): `"cancel"` stops the run;
    /// `"note"` appends a bounded steering note injected into subsequent steps & emitted as thinking.
    pub fn steer(
        &self,
        run_id: &str,
        user_id: &str,
        action: &str,
        note: Option<&str>,
    ) -> RingResult<()> {
        match action.trim() {
            "cancel" => self.cancel(run_id, user_id),
            "note" => {
                let run = self.store.get_run(run_id)?.ok_or_else(|| {
                    RingError::not_found("run_not_found", format!("run '{run_id}' not found"))
                })?;
                if run.user_id != user_id {
                    return Err(RingError::policy_denied("run belongs to another user"));
                }
                if !matches!(run.status, RunStatus::Running | RunStatus::WaitingApproval) {
                    return Err(RingError::new(
                        "run_finished",
                        format!("run '{run_id}' is not active"),
                    ));
                }
                let text = note.map(str::trim).unwrap_or("");
                if text.is_empty() || text.chars().count() > 500 {
                    return Err(RingError::invalid_input(
                        "steer note must be 1..=500 characters",
                    ));
                }
                let redacted_note = redact_string_capped(text, 500);
                self.record_audit(
                    run_id,
                    user_id,
                    &run.client,
                    "ring_run_steered",
                    json!({ "action": "note", "note": &redacted_note }),
                )?;
                if let Ok(mut guard) = self.steer_notes.lock() {
                    guard
                        .entry(run_id.to_owned())
                        .or_default()
                        .push(redacted_note.clone());
                }
                let _ = self.emit_persisted(
                    run_id,
                    "thinking",
                    json!({
                        "run_id": run_id,
                        "step_id": "steer",
                        "text": format!("You added: {redacted_note}"),
                        "phase": "step",
                        "ts": now_utc_rfc3339(),
                    }),
                );
                Ok(())
            }
            other => Err(RingError::invalid_input(format!(
                "unknown steer action '{other}' (expected 'cancel' or 'note')"
            ))),
        }
    }

    /// Notes the user sent while this run was working, oldest first. Each is handed over once.
    fn take_steer_notes(&self, run_id: &str) -> Vec<String> {
        self.steer_notes
            .lock()
            .ok()
            .and_then(|mut g| g.remove(run_id))
            .unwrap_or_default()
    }

    fn cancel_queued_sends_for_run(
        &self,
        run_id: &str,
        user_id: &str,
        client: &str,
        reason: &str,
    ) -> RingResult<()> {
        let queued = self.store.list_queued_drafts_for_run(run_id)?;
        // Fail-closed audit intent before mutating queued_sends or SQLite state.
        for draft in &queued {
            self.record_audit(
                run_id,
                user_id,
                client,
                "ring_mail_cancelled",
                json!({
                    "phase": "intent",
                    "draft_id": draft.draft_id,
                    "reason": reason,
                }),
            )?;
        }
        if let Ok(guard) = self.queued_sends.lock() {
            for handle in guard.values() {
                if handle.run_id == run_id {
                    if let Ok(mut r) = handle.cancelled_reason.lock() {
                        if r.is_none() {
                            *r = Some(reason.to_owned());
                        }
                    }
                    handle.notify.notify_waiters();
                }
            }
        }
        let cancelled = self.store.cancel_queued_drafts_for_run(run_id)?;
        for draft in cancelled {
            self.record_audit(
                run_id,
                user_id,
                client,
                "ring_mail_cancelled",
                json!({
                    "draft_id": draft.draft_id,
                    "reason": reason,
                }),
            )?;
        }
        Ok(())
    }

    pub fn subscribe(
        &self,
        run_id: &str,
        after_seq: i64,
    ) -> RingResult<mpsc::UnboundedReceiver<RingEvent>> {
        if self.store.get_run(run_id)?.is_none() {
            return Err(RingError::not_found(
                "run_not_found",
                format!("run '{run_id}' not found"),
            ));
        }

        // Subscribe before reading SQLite so no live event is missed between replay and tail.
        let mut maybe_rx = self
            .broadcasters
            .lock()
            .ok()
            .and_then(|g| g.get(run_id).map(|tx| tx.subscribe()));

        let replay = self.store.list_events_after(run_id, after_seq)?;
        let (out_tx, out_rx) = mpsc::unbounded_channel();

        tokio::spawn(async move {
            let mut last_seq = after_seq;
            let mut saw_terminal = false;
            for ev in replay {
                if ev.seq > last_seq {
                    last_seq = ev.seq;
                }
                if ev.event == "done" || ev.event == "error" {
                    saw_terminal = true;
                }
                if out_tx.send(ev).is_err() {
                    return;
                }
            }
            if saw_terminal {
                return;
            }
            let Some(ref mut rx) = maybe_rx else {
                return;
            };
            while let Ok(ev) = rx.recv().await {
                if ev.seq > 0 && ev.seq <= last_seq {
                    continue;
                }
                if ev.seq > last_seq {
                    last_seq = ev.seq;
                }
                let is_terminal = ev.event == "done" || ev.event == "error";
                if out_tx.send(ev).is_err() {
                    return;
                }
                if is_terminal {
                    break;
                }
            }
        });

        Ok(out_rx)
    }

    pub async fn undo(&self, journal_id: &str, user_id: &str) -> RingResult<UndoResult> {
        let Some((journal, _)) = self.store.load_journal(journal_id)? else {
            return Err(RingError::not_found(
                "journal_not_found",
                format!("journal '{journal_id}' not found"),
            ));
        };
        if journal.user_id != user_id {
            self.record_raw_audit(json!({
                "kind": "ring_policy_denied",
                "run_id": "",
                "user": user_id,
                "client": "api",
                "step_id": "",
                "tool": "undo",
                "rule": "cross_user_journal",
                "detail": format!("cross-user access denied for journal '{journal_id}'"),
            }))?;
            return Err(RingError::not_found(
                "journal_not_found",
                format!("journal '{journal_id}' not found"),
            ));
        }

        if journal.kind == JournalKind::Email {
            if journal.status != JournalStatus::Applied {
                return Err(RingError::new(
                    "not_undoable",
                    "email send window has already closed",
                ));
            }
            let handle_parts = self.queued_sends.lock().ok().and_then(|g| {
                g.get(journal_id).map(|h| {
                    (
                        h.run_id.clone(),
                        h.draft_id.clone(),
                        Arc::clone(&h.notify),
                        Arc::clone(&h.cancelled_reason),
                    )
                })
            });
            let Some((run_id, draft_id, notify, cancelled_reason)) = handle_parts else {
                let _ =
                    self.store
                        .finalize_journal_status(journal_id, JournalStatus::Expired, None);
                return Err(RingError::new(
                    "not_undoable",
                    "email send window has already closed",
                ));
            };
            let is_queued = self
                .store
                .get_draft(&draft_id)?
                .is_some_and(|d| d.status == DraftStatus::Queued);
            if !is_queued {
                let _ =
                    self.store
                        .finalize_journal_status(journal_id, JournalStatus::Expired, None);
                return Err(RingError::new(
                    "not_undoable",
                    "email is already being sent or cancelled",
                ));
            }

            // Fail-closed audit intent before mutating SQLite draft/journal state.
            self.record_audit(
                &run_id,
                user_id,
                "api",
                "ring_undo",
                json!({
                    "phase": "intent",
                    "journal_id": journal_id,
                    "draft_id": &draft_id,
                }),
            )?;

            if let Ok(mut r) = cancelled_reason.lock() {
                if r.is_none() {
                    *r = Some("user_undo".to_owned());
                }
            }
            let transitioned = self.store.transition_queued_draft_to_cancelled(&draft_id)?;
            if !transitioned {
                let _ =
                    self.store
                        .finalize_journal_status(journal_id, JournalStatus::Expired, None);
                return Err(RingError::new(
                    "not_undoable",
                    "email is already being sent or cancelled",
                ));
            }

            let now = now_utc_rfc3339();
            self.store
                .finalize_journal_status(journal_id, JournalStatus::Undone, Some(&now))?;
            notify.notify_waiters();

            self.record_audit(
                &run_id,
                user_id,
                "api",
                "ring_mail_cancelled",
                json!({
                    "draft_id": draft_id,
                    "reason": "user_undo",
                }),
            )?;
            self.record_audit(
                &run_id,
                user_id,
                "api",
                "ring_undo",
                json!({
                    "journal_id": journal_id,
                    "undone": 1,
                    "failed_count": 0,
                }),
            )?;

            return Ok(UndoResult {
                journal_id: journal_id.to_owned(),
                status: JournalStatus::Undone,
                undone: 1,
                failed: Vec::new(),
            });
        }

        self.audit
            .record_event(json!({
                "kind": "ring_undo",
                "run_id": "",
                "user": user_id,
                "client": "api",
                "phase": "intent",
                "journal_id": journal_id,
            }))
            .map_err(RingError::from)?;

        let res = undo_journal(self.host.as_ref(), &self.store, journal_id, user_id).await?;

        self.audit
            .record_event(json!({
                "kind": "ring_undo",
                "run_id": "",
                "user": user_id,
                "client": "api",
                "journal_id": res.journal_id,
                "undone": res.undone,
                "failed_count": res.failed.len(),
            }))
            .map_err(RingError::from)?;

        Ok(res)
    }

    pub fn list_undo(&self, user_id: &str) -> RingResult<Vec<JournalRow>> {
        self.store.list_undoable_journals(user_id)
    }

    pub fn get_run(&self, run_id: &str) -> RingResult<Option<RunRow>> {
        self.store.get_run(run_id)
    }

    pub fn list_runs(
        &self,
        user_id: &str,
        status: Option<RunStatus>,
        limit: usize,
    ) -> RingResult<Vec<RunRow>> {
        self.store.list_runs(user_id, status, limit)
    }

    fn register_run_channels(
        &self,
        run_id: &str,
        btx: broadcast::Sender<RingEvent>,
        cancel: CancelSignal,
    ) {
        if let Ok(mut g) = self.broadcasters.lock() {
            g.insert(run_id.to_owned(), btx);
        }
        if let Ok(mut g) = self.cancel_signals.lock() {
            g.insert(run_id.to_owned(), cancel);
        }
        let _ = self.runs_changed.send(run_id.to_owned());
    }

    fn cleanup_run_channels(&self, run_id: &str) {
        if let Ok(mut g) = self.broadcasters.lock() {
            g.remove(run_id);
        }
        if let Ok(mut g) = self.cancel_signals.lock() {
            g.remove(run_id);
        }
        if let Ok(mut g) = self.live_runs.lock() {
            g.remove(run_id);
        }
        if let Ok(mut g) = self.run_llms.lock() {
            g.remove(run_id);
        }
        if let Ok(mut g) = self.callers_by_run.lock() {
            g.remove(run_id);
        }
        let _ = self.runs_changed.send(run_id.to_owned());
    }

    fn resolve_caller_for_run(&self, run_id: &str, req: &StartRun) -> Option<AgentCaller> {
        if let Some(ref c) = req.caller {
            return Some(c.clone());
        }
        if let Ok(g) = self.callers_by_run.lock() {
            if let Some(c) = g.get(run_id) {
                return Some(c.clone());
            }
        }
        self.caller_resolver
            .as_ref()
            .and_then(|r| r.resolve_caller(&req.user_id))
    }

    /// Best-effort caller-scoped KB lookup for direct chat (top-3 hits).
    /// Returns `(evidence_add, context_add)`; empty when tool deps are absent,
    /// no caller resolves, the lookup fails, or nothing matches — callers then
    /// proceed with a clean evidence set so numeral verification stays silent.
    async fn chat_kb_snippets(
        &self,
        run_id: &str,
        req: &StartRun,
        prompt: &str,
    ) -> (String, String) {
        let Some(deps) = self.tool_deps.as_deref() else {
            return (String::new(), String::new());
        };
        let caller = self.resolve_caller_for_run(run_id, req);
        let query: String = prompt.chars().take(300).collect();
        if query.trim().is_empty() {
            return (String::new(), String::new());
        }
        let call = ToolCall {
            id: format!("chat_kb_{run_id}"),
            name: "kb_search".to_owned(),
            arguments: json!({ "query": query, "limit": 3 }),
        };
        let res = match execute_tool_call_with_caller(deps, &call, None, caller.as_ref()).await {
            Ok(r) => r,
            Err(_) => return (String::new(), String::new()),
        };
        if !res.ok {
            return (String::new(), String::new());
        }
        let trimmed = res.output.trim();
        let no_prefix = trimmed
            .strip_prefix(EVIDENCE_PREFIX)
            .unwrap_or(trimmed)
            .trim();
        let body = no_prefix
            .strip_suffix(EVIDENCE_SUFFIX)
            .unwrap_or(no_prefix)
            .trim();
        if body.is_empty() {
            return (String::new(), String::new());
        }
        // Context gets short readable hit lines; evidence keeps the full body
        // so numerals remain verifiable.
        let mut hit_lines = Vec::new();
        if let Ok(val) = serde_json::from_str::<Value>(body) {
            if let Some(hits) = val.get("hits").and_then(|h| h.as_array()) {
                for hit in hits.iter().take(3) {
                    let path = hit
                        .get("source_path")
                        .and_then(|v| v.as_str())
                        .unwrap_or("?");
                    let text = hit.get("text").and_then(|v| v.as_str()).unwrap_or("");
                    let clipped: String = text.chars().take(400).collect();
                    hit_lines.push(format!("{path}: {clipped}"));
                }
            }
        }
        if hit_lines.is_empty() {
            return (String::new(), String::new());
        }
        let context_add = format!("KB hits:\n{}", hit_lines.join("\n"));
        let evidence_add: String = body.chars().take(4000).collect();
        (evidence_add, context_add)
    }

    fn llm_for_run(&self, run_id: &str) -> Arc<dyn AgentLlm> {
        self.run_llms
            .lock()
            .ok()
            .and_then(|g| g.get(run_id).cloned())
            .unwrap_or_else(|| Arc::clone(&self.llm))
    }

    fn register_run_llm(
        self: &Arc<Self>,
        run_id: &str,
        model_id: Option<String>,
        enable_thinking: bool,
    ) {
        let adapter: Arc<dyn AgentLlm> = Arc::new(RingRunLlmAdapter {
            inner: Arc::clone(&self.llm),
            runtime: Arc::clone(self),
            run_id: run_id.to_owned(),
            model_id,
            enable_thinking,
        });
        if let Ok(mut g) = self.run_llms.lock() {
            g.insert(run_id.to_owned(), adapter);
        }
    }

    fn register_live_plan(&self, run_id: &str, plan: &Plan, state: &RunState) {
        let entry = Arc::new(Mutex::new(LivePlanState {
            plan: plan.clone(),
            slots: state.slots.clone(),
            instances: state.instances.clone(),
            step_meta: state.step_meta.clone(),
            extra_pins: state.extra_pins.clone(),
            removed_steps: HashSet::new(),
            plan_version: state.plan_version.max(1),
        }));
        if let Ok(mut g) = self.live_runs.lock() {
            g.insert(run_id.to_owned(), entry);
        }
    }

    fn sync_to_live_plan(&self, run_id: &str, plan: &mut Plan, state: &mut RunState) {
        let handle = self
            .live_runs
            .lock()
            .ok()
            .and_then(|g| g.get(run_id).cloned());
        if let Some(h) = handle {
            if let Ok(mut live) = h.lock() {
                // Update existing live steps ONLY when executor already advanced them off `Pending`,
                // preserving concurrent `edit_plan` edits on `Pending` steps (`title`/`args`).
                for lst in &mut live.plan.steps {
                    if let Some(local_st) = plan.steps.iter().find(|s| s.id == lst.id) {
                        if local_st.status != StepStatus::Pending {
                            *lst = local_st.clone();
                        }
                    }
                }
                // Append any newly added (replan) steps unless removed by an accepted `edit_plan`.
                for local_st in &plan.steps {
                    if !live.removed_steps.contains(&local_st.id)
                        && !live.plan.steps.iter().any(|s| s.id == local_st.id)
                    {
                        live.plan.steps.push(local_st.clone());
                    }
                }
                if live.plan.revision <= plan.revision {
                    live.plan.pins = plan.pins.clone();
                }
                for r in plan
                    .pins
                    .recipients
                    .iter()
                    .chain(state.extra_pins.recipients.iter())
                {
                    push_unique_recipient(&mut live.plan.pins.recipients, r);
                }
                for r in &state.extra_pins.recipients {
                    push_unique_recipient(&mut live.extra_pins.recipients, r);
                }
                live.plan.revision = live.plan.revision.max(plan.revision);

                for inst in &state.instances {
                    if let Some(existing) =
                        live.instances.iter_mut().find(|i| i.prefix == inst.prefix)
                    {
                        existing.started |= inst.started;
                        if inst.missing_slot_reason.is_some() {
                            existing.missing_slot_reason = inst.missing_slot_reason.clone();
                        }
                    } else {
                        live.instances.push(inst.clone());
                    }
                }
                let live_ref = &mut *live;
                for inst in &live_ref.instances {
                    if inst.started {
                        if let Some(smap) = state.slots.get(&inst.prefix) {
                            live_ref.slots.insert(inst.prefix.clone(), smap.clone());
                        }
                    }
                }
                for (sid, meta) in &state.step_meta {
                    if !live_ref.removed_steps.contains(sid) {
                        live_ref
                            .step_meta
                            .entry(sid.clone())
                            .or_insert_with(|| meta.clone());
                    }
                }

                live.plan_version = live.plan_version.saturating_add(1);
                *plan = live.plan.clone();
                state.slots = live.slots.clone();
                state.instances = live.instances.clone();
                state.step_meta = live.step_meta.clone();
                state.extra_pins = live.extra_pins.clone();
                state.plan_version = live.plan_version;
            }
        }
    }

    fn pull_from_live_plan(&self, run_id: &str, plan: &mut Plan, state: &mut RunState) {
        let handle = self
            .live_runs
            .lock()
            .ok()
            .and_then(|g| g.get(run_id).cloned());
        if let Some(h) = handle {
            if let Ok(live) = h.lock() {
                *plan = live.plan.clone();
                state.slots = live.slots.clone();
                state.instances = live.instances.clone();
                state.step_meta = live.step_meta.clone();
                state.extra_pins = live.extra_pins.clone();
                state.plan_version = live.plan_version;
            }
        }
    }

    fn add_live_recipient_pin(&self, run_id: &str, addr: &str) {
        let handle = self
            .live_runs
            .lock()
            .ok()
            .and_then(|g| g.get(run_id).cloned());
        if let Some(h) = handle {
            if let Ok(mut live) = h.lock() {
                let added_plan = push_unique_recipient(&mut live.plan.pins.recipients, addr);
                let added_extra = push_unique_recipient(&mut live.extra_pins.recipients, addr);
                if added_plan || added_extra {
                    live.plan_version = live.plan_version.saturating_add(1);
                }
            }
        }
    }

    /// Atomically inspect the live plan, select the next pending step, and mark an unstarted
    /// instance `started = true` (bumping `plan_version`) under the same lock so concurrent
    /// `edit_plan` `set_slots` calls cannot race Phase-2 slot filling.
    fn claim_next_pending_or_start_instance(
        &self,
        run_id: &str,
        plan: &mut Plan,
        state: &mut RunState,
    ) -> RingResult<Option<(String, String, bool)>> {
        let handle = self
            .live_runs
            .lock()
            .ok()
            .and_then(|g| g.get(run_id).cloned());
        if let Some(h) = handle {
            let mut live = h
                .lock()
                .map_err(|_| RingError::internal("live plan mutex poisoned"))?;
            let Some(step_idx) = live
                .plan
                .steps
                .iter()
                .position(|s| s.status == StepStatus::Pending)
            else {
                *plan = live.plan.clone();
                state.slots = live.slots.clone();
                state.instances = live.instances.clone();
                state.step_meta = live.step_meta.clone();
                state.extra_pins = live.extra_pins.clone();
                state.plan_version = live.plan_version;
                return Ok(None);
            };
            let step_id = live.plan.steps[step_idx].id.clone();
            let inst_prefix = live
                .step_meta
                .get(&step_id)
                .map(|m| m.instance.clone())
                .unwrap_or_else(|| step_id.split('.').next().unwrap_or("a").to_owned());
            let inst_already_started = live
                .instances
                .iter()
                .find(|i| i.prefix == inst_prefix)
                .map(|i| i.started)
                .unwrap_or(true);
            if !inst_already_started {
                if let Some(inst_meta) = live.instances.iter_mut().find(|i| i.prefix == inst_prefix)
                {
                    inst_meta.started = true;
                }
                live.plan_version = live.plan_version.saturating_add(1);
            }
            *plan = live.plan.clone();
            state.slots = live.slots.clone();
            state.instances = live.instances.clone();
            state.step_meta = live.step_meta.clone();
            state.extra_pins = live.extra_pins.clone();
            state.plan_version = live.plan_version;
            return Ok(Some((step_id, inst_prefix, !inst_already_started)));
        }

        let Some(step_idx) = plan
            .steps
            .iter()
            .position(|s| s.status == StepStatus::Pending)
        else {
            return Ok(None);
        };
        let step_id = plan.steps[step_idx].id.clone();
        let inst_prefix = state
            .step_meta
            .get(&step_id)
            .map(|m| m.instance.clone())
            .unwrap_or_else(|| step_id.split('.').next().unwrap_or("a").to_owned());
        let inst_already_started = state
            .instances
            .iter()
            .find(|i| i.prefix == inst_prefix)
            .map(|i| i.started)
            .unwrap_or(true);
        if !inst_already_started {
            if let Some(inst_meta) = state.instances.iter_mut().find(|i| i.prefix == inst_prefix) {
                inst_meta.started = true;
            }
            state.plan_version = state.plan_version.saturating_add(1);
        }
        Ok(Some((step_id, inst_prefix, !inst_already_started)))
    }

    /// Merge Phase-2 slot/step updates for `inst_prefix` into `live` under lock without
    /// resurrecting steps that a concurrent `edit_plan` may have removed on another instance.
    fn merge_phase2_into_live(
        &self,
        run_id: &str,
        inst_prefix: &str,
        local_slots: Option<&BTreeMap<String, Value>>,
        local_plan: &Plan,
        plan: &mut Plan,
        state: &mut RunState,
    ) -> RingResult<()> {
        let handle = self
            .live_runs
            .lock()
            .ok()
            .and_then(|g| g.get(run_id).cloned());
        if let Some(h) = handle {
            let mut live = h
                .lock()
                .map_err(|_| RingError::internal("live plan mutex poisoned"))?;
            if let Some(slot_vals) = local_slots {
                live.slots.insert(inst_prefix.to_owned(), slot_vals.clone());
            }
            live.plan.slots = build_plan_slots(
                &live.instances,
                &live.slots,
                &self.recipes,
                &BTreeMap::new(),
                None,
            );
            let live_ref = &mut *live;
            for st in &mut live_ref.plan.steps {
                let belongs = live_ref
                    .step_meta
                    .get(&st.id)
                    .map(|m| m.instance == inst_prefix)
                    .unwrap_or_else(|| st.id.starts_with(&format!("{inst_prefix}.")));
                if belongs && st.status == StepStatus::Pending {
                    if let Some(updated) = local_plan.steps.iter().find(|s| s.id == st.id) {
                        st.title = updated.title.clone();
                        st.args = updated.args.clone();
                        st.status = updated.status;
                    }
                }
            }
            live.plan_version = live.plan_version.saturating_add(1);
            *plan = live.plan.clone();
            state.slots = live.slots.clone();
            state.instances = live.instances.clone();
            state.step_meta = live.step_meta.clone();
            state.extra_pins = live.extra_pins.clone();
            state.plan_version = live.plan_version;
        }
        Ok(())
    }

    /// Atomically transition `step_id` from `Pending` -> `Running` and bump `plan_version`
    /// under the live plan lock. Returns `Ok(None)` if a concurrent `edit_plan` removed or
    /// invalidated the target step before dispatch.
    fn claim_step_running(
        &self,
        run_id: &str,
        step_id: &str,
        plan: &mut Plan,
        state: &mut RunState,
    ) -> RingResult<Option<usize>> {
        let handle = self
            .live_runs
            .lock()
            .ok()
            .and_then(|g| g.get(run_id).cloned());
        if let Some(h) = handle {
            let mut live = h
                .lock()
                .map_err(|_| RingError::internal("live plan mutex poisoned"))?;
            let pos = live
                .plan
                .steps
                .iter()
                .position(|s| s.id == step_id && s.status == StepStatus::Pending);
            let Some(idx) = pos else {
                *plan = live.plan.clone();
                state.slots = live.slots.clone();
                state.instances = live.instances.clone();
                state.step_meta = live.step_meta.clone();
                state.extra_pins = live.extra_pins.clone();
                state.plan_version = live.plan_version;
                return Ok(None);
            };
            live.plan.steps[idx].status = StepStatus::Running;
            live.plan_version = live.plan_version.saturating_add(1);
            *plan = live.plan.clone();
            state.slots = live.slots.clone();
            state.instances = live.instances.clone();
            state.step_meta = live.step_meta.clone();
            state.extra_pins = live.extra_pins.clone();
            state.plan_version = live.plan_version;
            return Ok(Some(idx));
        }
        let pos = plan
            .steps
            .iter()
            .position(|s| s.id == step_id && s.status == StepStatus::Pending);
        if let Some(idx) = pos {
            plan.steps[idx].status = StepStatus::Running;
            state.plan_version = state.plan_version.saturating_add(1);
        }
        Ok(pos)
    }

    /// Edit pending steps or unstarted instance slots while a run is `running` or
    /// `waiting_approval` (CONTRACTS C3 `POST /api/ring/runs/{id}/plan`, SECURITY S3).
    /// Uses optimistic `plan_version` CAS around validation/persistence so an edit can
    /// never race executor step dispatch.
    pub fn edit_plan(
        &self,
        run_id: &str,
        user_id: &str,
        edit: EditPlanRequest,
    ) -> RingResult<Plan> {
        let run = self.store.get_run(run_id)?.ok_or_else(|| {
            RingError::not_found("run_not_found", format!("run '{run_id}' not found"))
        })?;
        if run.user_id != user_id {
            return Err(RingError::policy_denied("run belongs to another user"));
        }
        if !matches!(run.status, RunStatus::Running | RunStatus::WaitingApproval) {
            return Err(RingError::new(
                "run_finished",
                format!("cannot edit plan while run is {:?}", run.status),
            ));
        }

        let live_handle = self
            .live_runs
            .lock()
            .ok()
            .and_then(|g| g.get(run_id).cloned());

        let base_state: RunState = run
            .state_json
            .as_deref()
            .map(serde_json::from_str)
            .transpose()
            .map_err(|e| RingError::internal(format!("corrupt state_json: {e}")))?
            .unwrap_or_default();

        // 1. Snapshot `(plan, state, plan_version)` under mutex, then release lock before
        // validating, auditing, and persisting.
        let mut plan: Plan;
        let mut state = base_state.clone();
        let snap_version: u64;
        if let Some(ref h) = live_handle {
            let live = h
                .lock()
                .map_err(|_| RingError::internal("live plan mutex poisoned"))?;
            plan = live.plan.clone();
            state.slots = live.slots.clone();
            state.instances = live.instances.clone();
            state.step_meta = live.step_meta.clone();
            state.extra_pins = live.extra_pins.clone();
            state.plan_version = live.plan_version;
            snap_version = live.plan_version;
        } else {
            let plan_json = run
                .plan_json
                .as_deref()
                .ok_or_else(|| RingError::new("run_finished", "run has no plan"))?;
            plan = serde_json::from_str(plan_json)
                .map_err(|e| RingError::internal(format!("corrupt plan_json: {e}")))?;
            snap_version = state.plan_version.max(1);
        }

        // Validate targets helper shared across initial check and post-lock CAS check.
        let validate_targets = |cur_plan: &Plan, cur_state: &RunState| -> RingResult<()> {
            for sid in &edit.remove_steps {
                let Some(st) = cur_plan.steps.iter().find(|s| &s.id == sid) else {
                    return Err(RingError::new(
                        "step_not_pending",
                        format!("step '{sid}' is not in plan"),
                    ));
                };
                if st.status != StepStatus::Pending {
                    return Err(RingError::new(
                        "step_not_pending",
                        format!("step '{sid}' is {:?}, not pending", st.status),
                    ));
                }
            }
            for sid in edit.set_intent.keys() {
                let Some(st) = cur_plan.steps.iter().find(|s| &s.id == sid) else {
                    return Err(RingError::new(
                        "step_not_pending",
                        format!("step '{sid}' is not in plan"),
                    ));
                };
                if st.status != StepStatus::Pending {
                    return Err(RingError::new(
                        "step_not_pending",
                        format!("step '{sid}' is {:?}, not pending", st.status),
                    ));
                }
            }
            for prefix in edit.set_slots.keys() {
                let inst_started = cur_state
                    .instances
                    .iter()
                    .find(|i| &i.prefix == prefix)
                    .map(|i| i.started)
                    .unwrap_or(false);
                let any_step_started = cur_plan.steps.iter().any(|s| {
                    let belongs = cur_state
                        .step_meta
                        .get(&s.id)
                        .map(|m| &m.instance == prefix)
                        .unwrap_or_else(|| s.id.starts_with(&format!("{prefix}.")));
                    belongs && s.status != StepStatus::Pending
                });
                if inst_started || any_step_started {
                    return Err(RingError::new(
                        "step_not_pending",
                        format!("instance '{prefix}' has already started"),
                    ));
                }
            }
            Ok(())
        };

        validate_targets(&plan, &state)?;

        // 2. Apply edits on the cloned snapshot without holding the mutex.
        if !edit.remove_steps.is_empty() {
            plan.steps.retain(|s| !edit.remove_steps.contains(&s.id));
            for sid in &edit.remove_steps {
                state.step_meta.remove(sid);
            }
        }

        // `set_intent` is untrusted user prose/hint only; never alters slots or pins.
        for (sid, new_intent) in &edit.set_intent {
            if let Some(st) = plan.steps.iter_mut().find(|s| &s.id == sid) {
                st.title = new_intent.clone();
            }
            if let Some(meta) = state.step_meta.get_mut(sid) {
                meta.hint = Some(new_intent.clone());
            }
        }

        if !edit.set_slots.is_empty() {
            for (prefix, updates) in &edit.set_slots {
                let recipe_id = state
                    .instances
                    .iter()
                    .find(|i| &i.prefix == prefix)
                    .and_then(|i| i.recipe_id.clone())
                    .or_else(|| {
                        if prefix == "a" {
                            run.recipe_id.clone()
                        } else {
                            None
                        }
                    });
                let rec = recipe_id
                    .as_deref()
                    .and_then(|rid| self.recipes.iter().find(|r| r.id == rid));
                let slot_map = state.slots.entry(prefix.clone()).or_default();
                for (sname, raw_val) in updates {
                    let resolved = if let Some(r) = rec {
                        let Some(sdef) = r.slots.get(sname) else {
                            return Err(RingError::invalid_input(format!(
                                "unknown slot '{sname}' for recipe '{}'",
                                r.id
                            )));
                        };
                        if matches!(sdef.slot_type.as_str(), "vpath_dir" | "vpath_file") {
                            if raw_val.is_null() && sdef.required {
                                return Err(RingError::invalid_input(format!(
                                    "required slot '{sname}' cannot be null"
                                )));
                            }
                            if let Some(s) = raw_val.as_str() {
                                let vp = self.roots.parse(s)?;
                                let resolved_opt = self.roots.resolve_existing_optional(&vp)?;
                                if let Some(abs) = resolved_opt {
                                    let is_dir = std::fs::symlink_metadata(&abs)
                                        .map(|m| m.is_dir())
                                        .unwrap_or(false);
                                    if sdef.slot_type == "vpath_dir" && !is_dir {
                                        return Err(RingError::invalid_input(format!(
                                            "path '{s}' is not a directory"
                                        )));
                                    }
                                    if sdef.slot_type == "vpath_file" && is_dir {
                                        return Err(RingError::invalid_input(format!(
                                            "path '{s}' names a directory, not a file"
                                        )));
                                    }
                                }
                            } else if !raw_val.is_null() {
                                return Err(RingError::invalid_input(format!(
                                    "slot '{sname}' must be a virtual path string"
                                )));
                            }
                        }
                        let mut dummy = None;
                        let out = resolve_contact_slot_if_needed(
                            &self.store,
                            user_id,
                            sdef,
                            raw_val.clone(),
                            true,
                            &mut dummy,
                        )?;
                        if let Some(msg) = dummy {
                            return Err(RingError::invalid_input(msg));
                        }
                        out
                    } else {
                        raw_val.clone()
                    };
                    slot_map.insert(sname.clone(), resolved);
                }

                // Re-render pending step titles and args for this instance.
                if let Some(r) = rec {
                    let today_str = Local::now().format("%Y-%m-%d").to_string();
                    let s_map = state.slots.get(prefix).cloned().unwrap_or_default();
                    for st in &mut plan.steps {
                        let belongs = state
                            .step_meta
                            .get(&st.id)
                            .map(|m| &m.instance == prefix)
                            .unwrap_or_else(|| st.id.starts_with(&format!("{prefix}.")));
                        if belongs && st.status == StepStatus::Pending {
                            if let Some(local_id) = state
                                .step_meta
                                .get(&st.id)
                                .map(|m| m.recipe_step_id.as_str())
                                .or_else(|| st.id.strip_prefix(&format!("{prefix}.")))
                            {
                                if let Some(rs) = r.steps.iter().find(|x| x.id == local_id) {
                                    if !edit.set_intent.contains_key(&st.id) {
                                        st.title = render_best_effort_title(
                                            &rs.title, &s_map, &r.slots, user_id, &today_str,
                                        );
                                    }
                                    st.args = render_best_effort_args(
                                        &rs.args, &s_map, &r.slots, user_id, &today_str,
                                    );
                                }
                            }
                        }
                    }
                }
            }

            let inst_refs: Vec<(String, Option<&Recipe>)> = if state.instances.is_empty() {
                vec![(
                    "a".to_owned(),
                    run.recipe_id
                        .as_deref()
                        .and_then(|rid| self.recipes.iter().find(|r| r.id == rid)),
                )]
            } else {
                state
                    .instances
                    .iter()
                    .filter(|i| i.missing_slot_reason.is_none())
                    .map(|i| {
                        (
                            i.prefix.clone(),
                            i.recipe_id
                                .as_deref()
                                .and_then(|rid| self.recipes.iter().find(|r| r.id == rid)),
                        )
                    })
                    .collect()
            };
            // Ensure edited slots never widen pins beyond baseline, while preserving `extra_pins` (S3).
            let baseline_pins = plan.pins.clone();
            let candidate_pins =
                collect_pins_from_slot_maps(&inst_refs, &state.slots, &state.extra_pins);
            ensure_pins_within_baseline(&baseline_pins, &candidate_pins)?;
            plan.pins = candidate_pins;
            plan.slots = build_plan_slots(
                &state.instances,
                &state.slots,
                &self.recipes,
                &BTreeMap::new(),
                run.recipe_id.as_deref(),
            );
        }

        plan.revision += 1;
        state.plan_version = snap_version.saturating_add(1);

        let plan_json = serde_json::to_string(&plan)
            .map_err(|e| RingError::internal(format!("failed serializing plan: {e}")))?;
        let state_json = serde_json::to_string(&state)
            .map_err(|e| RingError::internal(format!("failed serializing state: {e}")))?;

        let hook_opt = self
            .edit_before_commit_hook
            .lock()
            .ok()
            .and_then(|g| g.clone());
        if let Some(hook) = hook_opt {
            hook(run_id);
        }

        // 3. Reacquire lock and perform CAS check BEFORE touching SQLite or audit so a lost
        // race never clobbers newer executor checkpoints.
        if let Some(ref h) = live_handle {
            let mut live = h
                .lock()
                .map_err(|_| RingError::internal("live plan mutex poisoned"))?;
            let version_ok = live.plan_version == snap_version;
            let live_state_view = RunState {
                slots: live.slots.clone(),
                instances: live.instances.clone(),
                step_meta: live.step_meta.clone(),
                extra_pins: live.extra_pins.clone(),
                plan_version: live.plan_version,
                ..base_state.clone()
            };
            let target_check = validate_targets(&live.plan, &live_state_view);
            if version_ok && target_check.is_ok() {
                self.store.update_run_plan_and_state(
                    run_id,
                    run.status,
                    Some(&plan_json),
                    &state_json,
                )?;
                live.plan = plan.clone();
                live.slots = state.slots;
                live.instances = state.instances;
                live.step_meta = state.step_meta;
                live.extra_pins = state.extra_pins;
                live.removed_steps.extend(edit.remove_steps.iter().cloned());
                live.plan_version = state.plan_version;
            } else {
                let actual_version = live.plan_version;
                drop(live);

                let reason = if target_check.is_err() {
                    "step_not_pending"
                } else {
                    "plan_changed"
                };
                self.record_audit(
                    run_id,
                    user_id,
                    &run.client,
                    "ring_plan_edit_aborted",
                    json!({
                        "plan_id": plan.plan_id,
                        "expected_version": snap_version,
                        "actual_version": actual_version,
                        "reason": reason,
                    }),
                )?;
                target_check?;
                return Err(RingError::new(
                    "plan_changed",
                    format!(
                        "plan changed concurrently (expected version {snap_version}, saw {actual_version})"
                    ),
                ));
            }
        } else {
            self.store.update_run_plan_and_state(
                run_id,
                run.status,
                Some(&plan_json),
                &state_json,
            )?;
        }

        let audit_steps: Vec<Value> = plan
            .steps
            .iter()
            .map(|s| {
                json!({
                    "id": s.id,
                    "tool": s.tool,
                    "effect": s.effect,
                    "tier": s.tier,
                })
            })
            .collect();
        self.record_audit(
            run_id,
            user_id,
            &run.client,
            "ring_plan",
            json!({
                "plan_id": plan.plan_id,
                "revision": plan.revision,
                "source": "user_edit",
                "pins": plan.pins,
                "steps": audit_steps,
            }),
        )?;

        self.emit_persisted(run_id, "plan", json!({ "run_id": run_id, "plan": plan }))?;
        Ok(plan)
    }

    fn broadcast(&self, run_id: &str, ev: RingEvent) {
        if let Ok(g) = self.broadcasters.lock() {
            if let Some(tx) = g.get(run_id) {
                let _ = tx.send(ev);
            }
        }
    }

    fn emit_persisted(&self, run_id: &str, name: &str, data: Value) -> RingResult<RingEvent> {
        let ev = self.store.append_event(run_id, name, &data)?;
        self.broadcast(run_id, ev.clone());
        Ok(ev)
    }

    fn emit_checkpoint(
        &self,
        run_id: &str,
        status: RunStatus,
        plan: &Plan,
        state: &RunState,
        step_id: &str,
    ) -> RingResult<()> {
        let live_handle = self
            .live_runs
            .lock()
            .ok()
            .and_then(|g| g.get(run_id).cloned());
        let ev = if let Some(ref h) = live_handle {
            let live = h
                .lock()
                .map_err(|_| RingError::internal("live plan mutex poisoned"))?;
            let persisted_state = RunState {
                slots: live.slots.clone(),
                instances: live.instances.clone(),
                step_meta: live.step_meta.clone(),
                extra_pins: live.extra_pins.clone(),
                plan_version: live.plan_version,
                ..state.clone()
            };
            let plan_json = serde_json::to_string(&live.plan)
                .map_err(|e| RingError::internal(format!("failed serializing plan: {e}")))?;
            let state_json = serde_json::to_string(&persisted_state)
                .map_err(|e| RingError::internal(format!("failed serializing state: {e}")))?;
            self.store
                .commit_checkpoint(run_id, status, &plan_json, &state_json, step_id)?
        } else {
            let plan_json = serde_json::to_string(plan)
                .map_err(|e| RingError::internal(format!("failed serializing plan: {e}")))?;
            let state_json = serde_json::to_string(state)
                .map_err(|e| RingError::internal(format!("failed serializing state: {e}")))?;
            self.store
                .commit_checkpoint(run_id, status, &plan_json, &state_json, step_id)?
        };
        self.broadcast(run_id, ev);
        Ok(())
    }

    fn record_raw_audit(&self, payload: Value) -> RingResult<u64> {
        self.audit.record_event(payload).map_err(|err| {
            tracing::error!(error = %err, "audit sink unavailable");
            RingError::new("audit_unavailable", "audit sink unavailable")
        })
    }

    fn record_audit(
        &self,
        run_id: &str,
        user: &str,
        client: &str,
        kind: &str,
        extra: Value,
    ) -> RingResult<u64> {
        let mut obj = match extra {
            Value::Object(m) => m,
            _ => serde_json::Map::new(),
        };
        obj.insert("kind".into(), json!(kind));
        obj.insert("run_id".into(), json!(run_id));
        obj.insert("user".into(), json!(user));
        obj.insert("client".into(), json!(client));

        self.record_raw_audit(Value::Object(obj))
    }

    fn fail_run(&self, run_id: &str, code: &str, message: &str) -> RingResult<()> {
        match self.store.get_run(run_id) {
            Ok(Some(existing))
                if matches!(
                    existing.status,
                    RunStatus::Completed | RunStatus::Partial | RunStatus::Cancelled
                ) =>
            {
                return Ok(());
            }
            Ok(_) => {}
            Err(err) => {
                tracing::error!(run_id = %run_id, error = %err, "fail_run get_run failed");
            }
        }
        let status_res = self.store.update_run_status(
            run_id,
            RunStatus::Failed,
            Some(message),
            Some(&now_utc_rfc3339()),
        );
        if let Err(ref err) = status_res {
            tracing::error!(run_id = %run_id, error = %err, "fail_run update_run_status failed");
        }
        let payload = json!({
            "run_id": run_id,
            "code": code,
            "message": message,
        });
        let emit_res = self.emit_persisted(run_id, "error", payload.clone());
        if let Err(ref err) = emit_res {
            tracing::error!(run_id = %run_id, error = %err, "fail_run emit_persisted failed");
            // Still notify live SSE subscribers even if event persistence failed.
            self.broadcast(
                run_id,
                RingEvent {
                    seq: 0,
                    ts: now_utc_rfc3339(),
                    run_id: run_id.to_owned(),
                    event: "error".to_owned(),
                    data: payload,
                },
            );
        }
        status_res.and(emit_res.map(|_| ()))
    }

    #[allow(clippy::too_many_arguments)]
    fn close_frame_delegation(
        &self,
        run_id: &str,
        req: &StartRun,
        step_id: &str,
        step_agent: &str,
        step_title: &str,
        frame_delegation: &Option<String>,
        ok: bool,
        artifacts: &[String],
        err: Option<AgentReportError>,
    ) -> RingResult<()> {
        let Some(ref dlg_id) = frame_delegation else {
            return Ok(());
        };
        let status_str = if ok { "finished" } else { "failed" };
        let summary_str = if ok {
            step_title.to_owned()
        } else if let Some(ref e) = err {
            e.message.clone()
        } else {
            format!("{step_title} did not complete")
        };
        let report = AgentReport {
            ok,
            summary: summary_str,
            findings: Vec::new(),
            tables: Vec::new(),
            artifacts: artifacts.to_vec(),
            remaining: Vec::new(),
            facts: BTreeMap::new(),
            error: err,
        };
        self.record_audit(
            run_id,
            &req.user_id,
            &req.client,
            "ring_delegation",
            json!({
                "delegation_id": dlg_id,
                "bot_id": step_agent,
                "depth": 1,
                "status": status_str,
                "tokens_used": 0,
            }),
        )?;
        self.emit_persisted(
            run_id,
            "delegation",
            json!({
                "run_id": run_id,
                "delegation_id": dlg_id,
                "parent_step_id": step_id,
                "agent_path": [step_agent],
                "bot_id": step_agent,
                "task": step_title,
                "status": status_str,
                "depth": 1,
                "tokens_used": 0,
                "report": report,
            }),
        )?;
        Ok(())
    }

    async fn execute_run(
        self: Arc<Self>,
        run_id: String,
        req: StartRun,
        cancel: CancelSignal,
        is_resume: bool,
    ) {
        let started_at = Instant::now();
        // The user comes first: unfinished memory chores are redone after the next answer.
        if let Ok(mut tasks) = self.post_run_tasks.lock() {
            for task in tasks.drain(..) {
                task.abort();
            }
        }
        if req.model_id.is_some() || req.enable_thinking {
            self.register_run_llm(&run_id, req.model_id.clone(), req.enable_thinking);
        }
        if let Err(err) = self
            .execute_run_inner(&run_id, &req, &cancel, is_resume, started_at)
            .await
        {
            if let Err(fail_err) = self.fail_run(&run_id, err.code, &err.message) {
                tracing::error!(
                    run_id = %run_id,
                    run_err = %err,
                    fail_err = %fail_err,
                    "failed persisting run error state"
                );
            }
        }
        if let Ok(mut g) = self.steer_notes.lock() {
            g.remove(&run_id);
        }
        self.cleanup_run_channels(&run_id);
    }

    /// Tell the model to stop calling tools and answer from what it already has.
    fn wrap_up_native_loop(native: &mut NativeLoopState, reason: &str) {
        native.wrap_up = Some(reason.to_owned());
        native.tools.clear();
        native.messages.push(ChatMessage::new(
            ChatRole::User,
            format!("{reason} Do not call any more tools. Answer now from the results above. Say plainly what is done and what is not."),
        ));
    }

    fn answer_native_call(native: &mut NativeLoopState, call_id: &str, reason: &str) {
        native.messages.push(ChatMessage {
            role: ChatRole::Tool,
            content: json!({ "ok": false, "error": reason }).to_string(),
            tool_call_id: Some(call_id.to_owned()),
            tool_calls: Vec::new(),
            images: Vec::new(),
        });
    }

    /// Answer a call the executor will not run, so the model can correct itself.
    fn reject_native_call(native: &mut NativeLoopState, call_id: &str, reason: &str) {
        Self::answer_native_call(native, call_id, reason);
        native.corrections = native.corrections.saturating_add(1);
        if native.corrections > MAX_LOOP_CORRECTIONS {
            Self::wrap_up_native_loop(native, "You are repeating calls that do not help.");
        }
    }

    async fn native_loop_turn(
        &self,
        run_id: &str,
        native: &mut NativeLoopState,
        state: &mut RunState,
        pins: &PlanPins,
        cancel: &CancelSignal,
    ) -> RingResult<NativeLoopTurn> {
        loop {
            for note in self.take_steer_notes(run_id) {
                native.messages.push(ChatMessage::new(
                    ChatRole::User,
                    format!("New instruction from the user while you work: {note}\nThe request so far: {}", native.task),
                ));
                self.emit_persisted(
                    run_id,
                    "steer_applied",
                    json!({ "run_id": run_id, "note": note }),
                )?;
            }
            let budget =
                LOOP_PROMPT_BUDGET.saturating_sub(estimate_tool_definitions_tokens(&native.tools));
            let messages = fit_messages_to_budget(&native.messages, budget);
            let (delta_tx, mut delta_rx) = mpsc::unbounded_channel();
            let llm = self.llm_for_run(run_id);
            state.model_calls = state.model_calls.saturating_add(1);
            let response = {
                let mut call = std::pin::pin!(llm.stream_completion(
                    ModelRole::Reasoning,
                    messages,
                    CompletionOptions {
                        max_tokens: Some(1024),
                        temperature: Some(0.0),
                        tools: native.tools.clone(),
                        ..CompletionOptions::default()
                    },
                    delta_tx,
                ));
                let mut reset = true;
                let mut open = true;
                loop {
                    tokio::select! {
                        biased;
                        () = cancel.wait_cancelled() => return Ok(NativeLoopTurn::Cancelled),
                        delta = delta_rx.recv(), if open => match delta {
                            Some(delta) if native.stream && !delta.is_empty() => {
                                self.broadcast_answer_token(run_id, &delta, reset);
                                reset = false;
                            }
                            Some(_) => {}
                            None => open = false,
                        },
                        response = &mut call => break response,
                    }
                }
            };
            let response = match response {
                Ok(response) => response,
                Err(error) => {
                    let message = error.to_string();
                    if message
                        .to_ascii_lowercase()
                        .contains("invalid json arguments")
                    {
                        if !native.malformed_retry_used {
                            native.malformed_retry_used = true;
                            native.messages.push(ChatMessage::new(
                                ChatRole::User,
                                format!("The tool-call JSON was malformed: {message}. Return one valid tool call with valid JSON arguments, or answer in prose."),
                            ));
                            continue;
                        }
                        return Ok(NativeLoopTurn::Stop(message));
                    }
                    return Err(RingError::invalid_input(message));
                }
            };
            if !response.model.is_empty() {
                state.model_used = response.model;
            }
            if let Some(usage) = response.usage {
                state.prompt_tokens = state
                    .prompt_tokens
                    .saturating_add(usage.prompt_tokens as u64);
                state.completion_tokens = state
                    .completion_tokens
                    .saturating_add(usage.completion_tokens as u64);
            }
            let Some(mut call) = response.tool_calls.into_iter().next() else {
                let new_instruction = self
                    .steer_notes
                    .lock()
                    .is_ok_and(|notes| notes.contains_key(run_id));
                if new_instruction {
                    // The user added something while this answer was being written.
                    native
                        .messages
                        .push(ChatMessage::new(ChatRole::Assistant, response.content));
                    if native.stream {
                        self.broadcast_answer_token(run_id, "", true);
                    }
                    continue;
                }
                if let Some(nudge) = Self::second_look(native, state, &response.content) {
                    if native.stream {
                        self.broadcast_answer_token(run_id, "", true);
                    }
                    native
                        .messages
                        .push(ChatMessage::new(ChatRole::Assistant, response.content));
                    native.messages.push(ChatMessage::new(
                        ChatRole::User,
                        format!("{nudge}\nThe request is still: {}", native.task),
                    ));
                    continue;
                }
                return Ok(NativeLoopTurn::Prose(response.content));
            };
            if native.stream && !response.content.is_empty() {
                // The text was a preamble to a tool call, not the answer.
                self.broadcast_answer_token(run_id, "", true);
            }
            if native.tools.is_empty() {
                return Ok(NativeLoopTurn::Stop(
                    native
                        .wrap_up
                        .clone()
                        .unwrap_or_else(|| "No tools are available.".to_owned()),
                ));
            }
            if call.id.trim().is_empty() {
                call.id = generate_prefixed_id("tc_", 12);
            }
            let mut assistant = ChatMessage::new(ChatRole::Assistant, response.content);
            assistant.tool_calls.push(call.clone());
            native.messages.push(assistant);
            if !native
                .tools
                .iter()
                .any(|tool| tool.function.name == call.name)
            {
                let names: Vec<&str> = native
                    .tools
                    .iter()
                    .map(|t| t.function.name.as_str())
                    .collect();
                let reason = format!(
                    "There is no tool '{}'. Available tools: {}.",
                    call.name,
                    names.join(", ")
                );
                Self::reject_native_call(native, &call.id, &reason);
                continue;
            }
            let key = (call.name.clone(), canonical_json(&call.arguments));
            if native.previous_call.as_ref() == Some(&key) {
                Self::reject_native_call(
                    native,
                    &call.id,
                    "You just made this exact call. Use its result above, or try something different.",
                );
                continue;
            }
            if native.tool_turns >= MAX_LOOP_TOOL_TURNS {
                Self::reject_native_call(native, &call.id, "Tool step limit reached.");
                if native.wrap_up.is_none() {
                    Self::wrap_up_native_loop(native, "The tool step limit is reached.");
                }
                continue;
            }
            if matches!(call.name.as_str(), "move_files" | "copy_files") {
                let dest = call.arguments.get("dest").and_then(Value::as_str);
                let wanted = misses_named_destination(
                    &native.task,
                    dest.unwrap_or_default(),
                    &self.roots.available_names(),
                );
                if let Some(wanted) = wanted {
                    let reason = format!(
                        "Not done: the user named a different destination. Make the call again with dest in {wanted}."
                    );
                    Self::reject_native_call(native, &call.id, &reason);
                    continue;
                }
            }
            // A small model will happily "convert" a file it never opened. Before the first
            // file it makes, it must either look at the source or confirm the text is its own.
            let looked = native
                .executed_tools
                .iter()
                .any(|t| SOURCE_TOOLS.contains(&t.as_str()));
            if matches!(call.name.as_str(), "make_docx" | "make_xlsx" | "make_pptx")
                && !looked
                && !native.asked_source
            {
                native.asked_source = true;
                let mut close = String::new();
                if native
                    .tools
                    .iter()
                    .any(|t| t.function.name == "search_files")
                {
                    let found = self
                        .with_similar_files(
                            "search_files",
                            &json!({}),
                            &native.task,
                            json!({ "count": 0 }),
                            pins,
                            &mut state.taint,
                            &call.id,
                        )
                        .await;
                    if let Some(files) = found.get("similar_files") {
                        close = format!(" Files with a close name: {files}.");
                    }
                }
                let reason = format!(
                    "Not made yet: you have not opened any file.{close} If this comes from the user's file or data, open it with read_document first; never fill in made-up items. If the user only asked for text such as an email or a story, make no file and write it in your answer. If the user wants a file with your own writing, make the same call again. The request is still: {}",
                    native.task
                );
                Self::answer_native_call(native, &call.id, &reason);
                continue;
            }
            native.tool_turns += 1;
            native.previous_call = Some(key);
            native.pending_call_id = Some(call.id.clone());
            return Ok(NativeLoopTurn::Tool(call));
        }
    }

    /// Figures in `text` that neither the conversation nor any tool result contains.
    fn unsupported_figures(
        native: &NativeLoopState,
        state: &RunState,
        text: &str,
    ) -> VerifierReport {
        let mut evidence = build_run_evidence("", &state.facts, &state.step_outputs);
        for (i, message) in native.messages.iter().enumerate() {
            if i < native.opening_len || message.role == ChatRole::Tool {
                evidence.push('\n');
                // Tool results are JSON text; an escaped line break must not stick to a number.
                evidence.push_str(
                    &message
                        .content
                        .replace("\\n", "\n")
                        .replace("\\r", "\n")
                        .replace("\\t", " "),
                );
            }
        }
        check_numerals(text, &evidence)
    }

    /// Before an answer goes out: one push to try another route after a failure, and one to
    /// fix figures that came from nowhere.
    fn second_look(native: &mut NativeLoopState, state: &RunState, text: &str) -> Option<String> {
        if native.tools.is_empty() {
            return None;
        }
        if native.tool_turns == 0 {
            if native.asked_other_route || !only_asks_permission(&native.task, text) {
                return None;
            }
            native.asked_other_route = true;
            return Some(
                "Yes, that is what I asked for. Make the tool call now. The app shows me an approval before anything changes."
                    .to_owned(),
            );
        }
        if let (Some(failure), false) = (&native.last_failure, native.asked_other_route) {
            native.asked_other_route = true;
            return Some(format!(
                "The last step failed: {failure} Do not stop here. Try a different way now, for example search_files with part of the name, or another tool. If nothing else can work, say exactly what is missing."
            ));
        }
        if native.found_nothing && !native.asked_other_route {
            native.asked_other_route = true;
            return Some(
                "Your last search found nothing. Do not ask the user yet. If the result lists similar_files, open the likely one. Otherwise use search_files with one short word from the file's name."
                    .to_owned(),
            );
        }
        if !native.asked_figures {
            let report = Self::unsupported_figures(native, state, text);
            if !report.ok {
                native.asked_figures = true;
                let figures: Vec<&str> = report
                    .unsupported
                    .iter()
                    .take(6)
                    .map(|c| c.text.as_str())
                    .collect();
                return Some(format!(
                    "These figures are not in any result: {}. Get them with calc_table or another tool, or write the answer again without them.",
                    figures.join(", ")
                ));
            }
        }
        None
    }

    /// Drop sentences whose figures nothing supports.
    fn checked_answer(native: &NativeLoopState, state: &RunState, text: &str) -> String {
        if text.trim().is_empty() {
            return "Done.".to_owned();
        }
        if native.tool_turns == 0 {
            return text.to_owned();
        }
        let report = Self::unsupported_figures(native, state, text);
        if report.ok {
            return text.to_owned();
        }
        let kept = replace_unsupported_sentences(text, &report.unsupported)
            .lines()
            .map(|line| (line, line.replace(UNVERIFIED_PROSE_FALLBACK, "")))
            // A line that lost everything but its bullet goes too.
            .filter(|(line, kept)| line == kept || kept.contains(char::is_alphabetic))
            .map(|(_, kept)| kept)
            .collect::<Vec<_>>()
            .join("\n");
        format!("{}\n\nI left out a figure I could not check.", kept.trim())
            .trim()
            .to_owned()
    }

    /// Unsequenced draft text for the final answer; `reset` clears an earlier draft.
    fn broadcast_answer_token(&self, run_id: &str, delta: &str, reset: bool) {
        self.broadcast(
            run_id,
            RingEvent {
                seq: 0,
                ts: now_utc_rfc3339(),
                run_id: run_id.to_owned(),
                event: "token".into(),
                data: json!({
                    "run_id": run_id,
                    "delta": delta,
                    "step_id": "answer",
                    "draft": true,
                    "verified": false,
                    "reset": reset,
                }),
            },
        );
    }

    /// Start a loop turn. Returns the first tool call, or `None` when the run is already finished.
    async fn start_native_loop(
        &self,
        run_id: &str,
        req: &StartRun,
        mut native: NativeLoopState,
        state: &mut RunState,
        cancel: &CancelSignal,
        started_at: Instant,
    ) -> RingResult<Option<(ToolCall, NativeLoopState)>> {
        // No plan exists yet; the folders the user named are the only pins.
        let pins = PlanPins {
            source_root: extract_prompt_source_roots(&req.prompt, &self.roots.available_names()),
            ..PlanPins::default()
        };
        let (status, text, remaining) = match self
            .native_loop_turn(run_id, &mut native, state, &pins, cancel)
            .await?
        {
            NativeLoopTurn::Tool(call) => return Ok(Some((call, native))),
            NativeLoopTurn::Prose(text) => {
                self.finish_native_loop_prose(run_id, req, &text, &native, state, None, started_at)
                    .await?;
                return Ok(None);
            }
            NativeLoopTurn::Stop(message) => (DoneStatus::Partial, message.clone(), vec![message]),
            NativeLoopTurn::Cancelled => (
                DoneStatus::Cancelled,
                "Run cancelled.".to_owned(),
                Vec::new(),
            ),
        };
        self.finish_done_with_bot(
            run_id,
            req,
            status,
            &text,
            remaining,
            state,
            None,
            started_at,
            Some(&native.bot_id),
        )
        .await?;
        Ok(None)
    }

    /// Tools a coworker chooses from. The list depends only on the coworker, never on the
    /// wording of the prompt, so the model decides and the prompt cache stays warm.
    fn agent_turn_tools(&self, bot_id: &str) -> Vec<ToolDefinition> {
        let own = self
            .personas
            .iter()
            .find(|p| p.id == bot_id)
            .map(|p| p.ring_tools.as_slice())
            .unwrap_or_default();
        let extra = if bot_id == "lead" {
            LEAD_EXTRA_TOOLS
        } else {
            &[]
        };
        let mut names: Vec<String> = Vec::new();
        let everyday = AGENT_CORE_TOOLS
            .iter()
            .chain(extra)
            .map(|t| (*t).to_owned());
        for name in everyday.chain(own.iter().cloned()) {
            if !self.tool_is_available(&name) {
                continue;
            }
            if names.len() < AGENT_MAX_TOOLS && find_tool(&name).is_some() && !names.contains(&name)
            {
                names.push(name);
            }
        }
        // The lead hands work out. A coworker the user picked does the work itself.
        let others = if bot_id == "lead" {
            self.other_coworkers(bot_id)
        } else {
            Vec::new()
        };
        if !others.is_empty() {
            names.push("ask_agent".to_owned());
        }
        self.loop_tools_for(&names, others)
    }

    /// Company tools only exist while the vault is switched on.
    fn tool_is_available(&self, name: &str) -> bool {
        !VAULT_TOOLS.contains(&name)
            || self
                .tool_deps
                .as_ref()
                .and_then(|d| d.company_vault.as_ref())
                .is_some_and(|v| v.is_available())
    }

    fn other_coworkers(&self, bot_id: &str) -> Vec<String> {
        eligible_delegation_bots(&self.personas)
            .into_iter()
            .filter(|id| id != bot_id)
            .collect()
    }

    fn loop_tools_for(&self, names: &[String], allowed_bots: Vec<String>) -> Vec<ToolDefinition> {
        let ctx = SchemaCtx {
            allowed_bots,
            ..SchemaCtx::new()
        };
        names
            .iter()
            .filter_map(|name| {
                let spec = find_tool(name)?;
                let mut schema = (spec.schema)(&ctx);
                sanitize_native_loop_schema(&mut schema);
                Some(ToolDefinition::function(
                    spec.name,
                    crate::ring::llmcalls::tool_description(spec.name),
                    schema,
                ))
            })
            .collect()
    }

    /// Load the model and its standing instructions before the first message, which would
    /// otherwise wait for both.
    pub async fn prewarm(&self) {
        let native = self.build_agent_turn("lead", "hi", "", None, &RunState::default());
        let llm = self
            .llm
            .as_background_llm()
            .unwrap_or_else(|| Arc::clone(&self.llm));
        let (delta_tx, _delta_rx) = mpsc::unbounded_channel();
        let options = CompletionOptions {
            max_tokens: Some(1),
            temperature: Some(0.0),
            tools: native.tools,
            ..CompletionOptions::default()
        };
        if let Err(error) = llm
            .stream_completion(ModelRole::Reasoning, native.messages, options, delta_tx)
            .await
        {
            tracing::warn!(%error, "model prewarm failed; the first message will load it");
        }
    }

    /// One coworker working on one user message, with the real conversation before it.
    fn build_agent_turn(
        &self,
        bot_id: &str,
        task: &str,
        memory: &str,
        thread: Option<&HydratedThreadContext>,
        state: &RunState,
    ) -> NativeLoopState {
        let mut context = format!("Now: {}\n", Local::now().format("%A %Y-%m-%d %H:%M"));
        if !memory.trim().is_empty() {
            context.push_str(&format!("Memory:\n{}\n", memory.trim()));
        }
        if let Some(thread) = thread {
            context.push_str(&thread.background);
        }
        if !state.user_attachments.is_empty() {
            context.push_str(&format!(
                "Files the user attached: {}\n",
                state.user_attachments.join(", ")
            ));
        }
        let mut native = self.build_native_loop_state(
            bot_id,
            &context,
            &state.handles,
            task,
            self.agent_turn_tools(bot_id),
            None,
        );
        let coworkers: Vec<String> = self
            .other_coworkers(bot_id)
            .iter()
            .filter(|_| bot_id == "lead")
            .filter_map(|id| self.personas.iter().find(|p| &p.id == id))
            .map(|p| format!("- {} ({}): {}", p.id, p.name, p.description))
            .collect();
        if !coworkers.is_empty() {
            native.messages[0].content.push_str(&format!(
                "\n<coworkers>\nUse ask_agent only when another coworker is clearly better for a part of the job.\n{}\n</coworkers>",
                coworkers.join("\n")
            ));
        }
        let mut history: Vec<ChatMessage> = Vec::new();
        if let Some(thread) = thread {
            for (i, (user, answer)) in thread.turns.iter().enumerate() {
                history.push(ChatMessage::new(ChatRole::User, user.clone()));
                if i + 1 == thread.turns.len() {
                    let skip = thread.last_calls.len().saturating_sub(3);
                    for call in thread.last_calls.iter().skip(skip) {
                        let mut made = ChatMessage::new(ChatRole::Assistant, String::new());
                        made.tool_calls.push(call.clone());
                        history.push(made);
                        history.push(ChatMessage {
                            role: ChatRole::Tool,
                            content:
                                json!({ "ok": true, "note": "used in the answer that follows" })
                                    .to_string(),
                            tool_call_id: Some(call.id.clone()),
                            tool_calls: Vec::new(),
                            images: Vec::new(),
                        });
                    }
                }
                history.push(ChatMessage::new(ChatRole::Assistant, answer.clone()));
            }
        }
        native.messages.splice(1..1, history);
        native.opening_len = native.messages.len();
        native
    }

    /// A search that found nothing is where small models give up. People say "my meeting
    /// notes"; the file is `meeting_notes.md`. Add the files that share a word.
    #[allow(clippy::too_many_arguments)]
    async fn with_similar_files(
        &self,
        tool: &str,
        args: &Value,
        task: &str,
        mut value: Value,
        pins: &PlanPins,
        taint: &mut Vec<Taint>,
        step_id: &str,
    ) -> Value {
        let empty = value.get("count").and_then(Value::as_u64) == Some(0);
        if !empty || !matches!(tool, "search_files" | "kb_search") {
            return value;
        }
        let asked: String = ["name_contains", "name_glob", "content_query", "query"]
            .iter()
            .filter_map(|key| args.get(*key).and_then(Value::as_str))
            .chain(std::iter::once(task))
            .collect::<Vec<_>>()
            .join(" ")
            .to_lowercase();
        const COMMON: &[&str] = &[
            "the",
            "and",
            "for",
            "with",
            "from",
            "into",
            "that",
            "this",
            "what",
            "which",
            "where",
            "about",
            "have",
            "should",
            "could",
            "would",
            "please",
            "find",
            "file",
            "files",
            "folder",
            "document",
            "documents",
            "downloads",
            "desktop",
            "word",
            "did",
            "decide",
        ];
        let mut words: Vec<&str> = Vec::new();
        for word in asked.split(|c: char| !c.is_alphanumeric()) {
            if word.chars().count() >= 3
                && words.len() < 8
                && !COMMON.contains(&word)
                && !words.contains(&word)
            {
                words.push(word);
            }
        }
        let mut hits: BTreeMap<String, usize> = BTreeMap::new();
        for root in self.roots.available_names() {
            for word in &words {
                let query = serde_json::from_value(json!({
                    "root": format!("{root}:/"),
                    "name_contains": word,
                    "limit": 20,
                }));
                let Ok(query) = query else { continue };
                let Ok(found) = self.host.search(&query).await else {
                    continue;
                };
                for file in found.files {
                    let allowed = pins.source_root.is_empty()
                        || pins
                            .source_root
                            .iter()
                            .any(|p| vpath_matches_pin(&file.path, p));
                    if allowed && !file.is_dir {
                        *hits.entry(file.path.to_string()).or_default() += 1;
                    }
                }
            }
        }
        let mut ranked: Vec<(String, usize)> = hits.into_iter().collect();
        ranked.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| a.0.cmp(&b.0)));
        ranked.truncate(6);
        if let Some(object) = value.as_object_mut() {
            if ranked.is_empty() {
                object.insert(
                    "hint".to_owned(),
                    json!("Nothing matched. Try one shorter word, another folder, or list_dir."),
                );
            } else {
                taint.push(Taint {
                    level: TaintLevel::Names,
                    source: TaintSource::File,
                    source_ref: "similar_files".to_owned(),
                    step_id: step_id.to_owned(),
                });
                let paths: Vec<String> = ranked.into_iter().map(|(path, _)| path).collect();
                object.insert("similar_files".to_owned(), json!(paths));
                object.insert(
                    "hint".to_owned(),
                    json!("No exact match, but these file names are close. Open the likely one with read_document."),
                );
            }
        }
        value
    }

    #[allow(clippy::too_many_arguments)]
    fn emit_native_tool_result(
        &self,
        run_id: &str,
        native: &mut NativeLoopState,
        step_id: &str,
        tool_name: &str,
        ok: bool,
        output: Value,
        error: Option<&str>,
    ) -> RingResult<()> {
        let id = native
            .pending_call_id
            .take()
            .ok_or_else(|| RingError::internal("native loop tool result lost its call id"))?;
        let output = redact_value(&output).sanitized;
        let mut event = json!({
            "run_id": run_id,
            "step_id": step_id,
            "id": id,
            "name": tool_name,
            "ok": ok,
            "output": output,
        });
        let result_message = if ok {
            json!({ "ok": true, "output": output })
        } else {
            let message = error.unwrap_or("tool call failed");
            if let Some(object) = event.as_object_mut() {
                object.insert("error".into(), json!(message));
            }
            json!({ "ok": false, "error": message })
        };
        self.emit_persisted(run_id, "tool_result", event)?;
        native.found_nothing = ok
            && matches!(tool_name, "search_files" | "kb_search")
            && output.get("count").and_then(Value::as_u64) == Some(0);
        if ok {
            native.executed_tools.push(tool_name.to_owned());
            if matches!(tool_name, "search_files" | "list_dir") {
                if let Some(found) = first_locator_path(&output) {
                    native.last_locator_file = Some(found);
                }
            }
        }
        native.messages.push(ChatMessage {
            role: ChatRole::Tool,
            content: result_message.to_string(),
            tool_call_id: Some(id),
            tool_calls: Vec::new(),
            images: Vec::new(),
        });
        Ok(())
    }

    #[allow(clippy::too_many_arguments)]
    async fn finish_native_loop_prose(
        &self,
        run_id: &str,
        req: &StartRun,
        text: &str,
        native: &NativeLoopState,
        state: &RunState,
        plan: Option<&Plan>,
        started_at: Instant,
    ) -> RingResult<()> {
        let summary = Self::checked_answer(native, state, text);
        let (status, remaining) =
            if let Some(reason) = native.last_failure.as_ref().or(native.wrap_up.as_ref()) {
                (DoneStatus::Partial, vec![reason.clone()])
            } else {
                (DoneStatus::Completed, Vec::new())
            };
        self.finish_done_with_bot(
            run_id,
            req,
            status,
            &summary,
            remaining,
            state,
            plan,
            started_at,
            Some(&native.bot_id),
        )
        .await
    }

    async fn execute_run_inner(
        self: &Arc<Self>,
        run_id: &str,
        req: &StartRun,
        cancel: &CancelSignal,
        is_resume: bool,
        started_at: Instant,
    ) -> RingResult<()> {
        let mut state: RunState;
        let mut plan: Plan;
        let mut adhoc_recipes: BTreeMap<String, Recipe> = BTreeMap::new();
        let mut native_loop: Option<NativeLoopState> = None;
        let mut native_first_call: Option<ToolCall> = None;

        let run_meta = self.store.get_run(run_id)?;
        let thread_id = run_meta
            .as_ref()
            .and_then(|r| r.thread_id.clone())
            .or_else(|| req.thread_id.clone());
        let turn_index = run_meta.as_ref().map(|r| r.turn_index).unwrap_or(0);

        if !is_resume {
            self.record_audit(
                run_id,
                &req.user_id,
                &req.client,
                "ring_run_started",
                json!({
                    "prompt": req.prompt,
                    "mode": req.mode.as_str(),
                    "auto_approve": req.auto_approve.as_str(),
                    "thread_id": &thread_id,
                    "turn_index": turn_index,
                }),
            )?;

            self.emit_persisted(
                run_id,
                "run_started",
                json!({
                    "run_id": run_id,
                    "user": req.user_id,
                    "client": req.client,
                    "prompt": req.prompt,
                    "mode": req.mode.as_str(),
                    "thread_id": &thread_id,
                    "turn_index": turn_index,
                    "ts": now_utc_rfc3339(),
                }),
            )?;

            state = if run_meta.as_ref().is_some_and(|r| r.client == "routine") {
                run_meta
                    .as_ref()
                    .and_then(|r| r.state_json.as_deref())
                    .and_then(|s| serde_json::from_str::<RunState>(s).ok())
                    .unwrap_or_else(|| RunState {
                        model_used: self.config.default_model_name.clone(),
                        user_attachments: req.attachments.clone(),
                        ..RunState::default()
                    })
            } else {
                RunState {
                    model_used: self.config.default_model_name.clone(),
                    user_attachments: req.attachments.clone(),
                    ..RunState::default()
                }
            };

            let thread_ctx = self
                .hydrate_thread_context(&req.user_id, thread_id.as_deref(), run_id)
                .await?;
            // L-04: Greetings and identity checks start fresh without echoing prior thread topics.
            let thread_ctx_note = if is_greeting_or_identity_reset(&req.prompt) {
                None
            } else {
                thread_ctx.note.clone()
            };

            let mut routed_kind = "recipe";
            let mut routed_recipes: Vec<String> = Vec::new();
            let mut plan_source = PlanSource::Recipe;
            let mut plan_entries: Vec<PlanEntry> = Vec::new();
            let mut extra_pins = PlanPins::default();
            let available_roots = self.roots.available_names();

            let is_routine_run = run_meta.as_ref().is_some_and(|r| r.client == "routine");
            let routing_recipes: Vec<Recipe> = if is_routine_run {
                self.recipes
                    .iter()
                    .filter(|r| r.id != "routine_create")
                    .cloned()
                    .collect()
            } else {
                self.recipes.clone()
            };

            let routine_seeded_recipe = run_meta
                .as_ref()
                .filter(|r| r.client == "routine")
                .and_then(|r| r.recipe_id.clone())
                .filter(|rid| {
                    let t = rid.trim();
                    !t.is_empty()
                        && t != "freeform"
                        && (t != "digest" || self.recipes.iter().any(|r| r.id == "digest"))
                });

            let at_mentions = if routine_seeded_recipe.is_none() {
                parse_at_mentions(&req.prompt, &self.personas)
            } else {
                Vec::new()
            };

            let route_decision = normalize_route_decision(if let Some(ref forced_rid) = routine_seeded_recipe {
                Route::Recipe(forced_rid.clone())
            } else if !at_mentions.is_empty() {
                Route::Chat
            } else {
                match route(&req.prompt, &routing_recipes) {
                    r @ Route::Refusal(_) => r,
                    other => {
                        if should_use_direct_delegation(
                            &req.prompt,
                            &self.personas,
                            &routing_recipes,
                        ) {
                            Route::Chat
                        } else {
                            other
                        }
                    }
                }
            });
            let agent_loop = self.config.executor == RingExecutorMode::Loop;
            // Only a short command ("stop the run") controls runs. In a longer sentence the
            // words "tasks" or "jobs" are the user's own work.
            let long_prompt = agent_loop && req.prompt.split_whitespace().count() > 6;
            let meta_control = match &route_decision {
                _ if long_prompt || !at_mentions.is_empty() => None,
                Route::Refusal(_) => None,
                Route::Chat => detect_meta_control_intent(&req.prompt),
                Route::Planner(c) if c.is_empty() => detect_meta_control_intent(&req.prompt),
                Route::Planner(_) | Route::Recipe(_) => None,
            };
            if !agent_loop
                && meta_control.is_none()
                && !matches!(route_decision, Route::Refusal(_))
                && prompt_targets_fresh_thread_doc(&req.prompt, &thread_ctx.docs)
            {
                for doc in &thread_ctx.docs {
                    if doc.tainted {
                        state.taint.push(Taint {
                            level: TaintLevel::Content,
                            source: TaintSource::File,
                            source_ref: doc.vpath.clone(),
                            step_id: "thread_doc".to_owned(),
                        });
                    }
                }
                self.store.update_run_route(run_id, "chat", None)?;
                self.record_audit(
                    run_id,
                    &req.user_id,
                    &req.client,
                    "ring_route",
                    json!({ "route": "chat", "recipes": [] }),
                )?;
                self.emit_persisted(
                    run_id,
                    "route",
                    json!({
                        "run_id": run_id,
                        "kind": "chat",
                        "recipes": [],
                        "family": "chat",
                    }),
                )?;
                let active_bot =
                    Self::resolve_chat_bot_id(&self.personas, req.bot_id.as_deref(), &req.prompt);
                let persona_opt = self.personas.iter().find(|p| p.id == active_bot);
                let (mem_ctx, _) =
                    self.load_prompt_memory(&req.user_id, Some(&active_bot), &req.prompt)?;
                let mem_opt = (!mem_ctx.trim().is_empty()).then_some(mem_ctx.as_str());
                let tctx_str = thread_ctx_note.as_deref().unwrap_or("");
                let base_ev = build_factual_evidence(&state.facts, &state.step_outputs);
                let base_ev = if thread_ctx.raw_doc_evidence.is_empty() {
                    base_ev
                } else {
                    format!("{base_ev}\n{}", thread_ctx.raw_doc_evidence)
                };
                let (kb_evidence, kb_context) =
                    self.chat_kb_snippets(run_id, req, &req.prompt).await;
                let evidence = if kb_evidence.is_empty() {
                    base_ev
                } else {
                    format!("{base_ev}\n{kb_evidence}")
                };
                let context_text = if kb_context.is_empty() {
                    tctx_str.to_owned()
                } else if tctx_str.is_empty() {
                    kb_context
                } else {
                    format!("{tctx_str}\n{kb_context}")
                };
                let verify_numerals = Self::should_verify_numerals(
                    !state.facts.is_empty(),
                    !state.step_outputs.is_empty(),
                    !thread_ctx.raw_doc_evidence.is_empty() || !kb_evidence.is_empty(),
                );
                let summary = self
                    .call_verified_prose(
                        run_id,
                        "chat",
                        &req.prompt,
                        &context_text,
                        &evidence,
                        mem_opt,
                        persona_opt,
                        verify_numerals,
                        &mut state,
                    )
                    .await?;
                return self
                    .finish_done(
                        run_id,
                        req,
                        DoneStatus::Completed,
                        &summary,
                        Vec::new(),
                        &state,
                        None,
                        started_at,
                    )
                    .await;
            }
            if let Some(meta_act) = meta_control {
                let (tool_name, step_title, args_map) = match meta_act {
                    MetaControlAction::RunsList => (
                        "runs_list",
                        "List recent and active Ring runs",
                        BTreeMap::new(),
                    ),
                    MetaControlAction::DaemonStatus => (
                        "daemon_status",
                        "Inspect Ring daemon status",
                        BTreeMap::new(),
                    ),
                    MetaControlAction::RunCancel(rid) => {
                        let mut m = BTreeMap::new();
                        if let Some(id) = rid {
                            m.insert("run_id".to_owned(), json!(id));
                        }
                        ("run_cancel", "Cancel Ring run", m)
                    }
                    MetaControlAction::RunResume(rid) => {
                        let mut m = BTreeMap::new();
                        if let Some(id) = rid {
                            m.insert("run_id".to_owned(), json!(id));
                        }
                        ("run_resume", "Resume interrupted Ring run", m)
                    }
                };
                let effect = find_tool(tool_name)
                    .map(|t| t.effect)
                    .unwrap_or(Effect::Meta);
                routed_kind = "planner";
                plan_source = PlanSource::Planner;
                routed_recipes.push(tool_name.to_owned());
                let meta_recipe = Recipe {
                    id: format!("meta_{tool_name}"),
                    title: step_title.to_owned(),
                    description: step_title.to_owned(),
                    family: "meta".to_owned(),
                    priority: 60,
                    matcher: RecipeMatch {
                        any: vec![".*".to_owned()],
                        all: Vec::new(),
                        none: Vec::new(),
                        examples: Vec::new(),
                        verbs: Vec::new(),
                    },
                    slots: BTreeMap::new(),
                    steps: vec![RecipeStepDef {
                        id: "ctrl".to_owned(),
                        tool: tool_name.to_owned(),
                        title: step_title.to_owned(),
                        args: args_map,
                        fill: Vec::new(),
                        hint: None,
                        context: Vec::new(),
                        agent: Some("lead".to_owned()),
                        on_error: "abort".to_owned(),
                        effect: Some(effect),
                        only_when_slot: None,
                        only_when_nonempty: None,
                    }],
                    finish: Some(RecipeFinish {
                        summary: Some("{{steps.ctrl.summary}}".to_owned()),
                        notify: false,
                        learn: None,
                    }),
                    valid: true,
                    compiled_any: Vec::new(),
                    compiled_all: Vec::new(),
                    compiled_none: Vec::new(),
                };
                adhoc_recipes.insert(meta_recipe.id.clone(), meta_recipe.clone());
                plan_entries.push(PlanEntry {
                    use_tool: meta_recipe.id.clone(),
                    intent: req.prompt.clone(),
                });
                self.store
                    .update_run_route(run_id, routed_kind, Some(&meta_recipe.id))?;
                self.record_audit(
                    run_id,
                    &req.user_id,
                    &req.client,
                    "ring_route",
                    json!({ "route": routed_kind, "recipes": &routed_recipes }),
                )?;
                self.emit_persisted(
                    run_id,
                    "route",
                    json!({
                        "run_id": run_id,
                        "kind": routed_kind,
                        "recipes": &routed_recipes,
                        "family": "meta",
                    }),
                )?;
            } else {
                match route_decision {
                    Route::Refusal(msg) => {
                        self.record_audit(
                            run_id,
                            &req.user_id,
                            &req.client,
                            "ring_policy_denied",
                            json!({
                                "step_id": "",
                                "tool": "",
                                "rule": "safety_refusal",
                                "detail": msg,
                            }),
                        )?;
                        return Err(RingError::policy_denied(msg));
                    }
                    Route::Planner(candidates) => {
                        plan_source = PlanSource::Planner;
                        let route_family = candidates
                            .first()
                            .and_then(|cid| self.recipes.iter().find(|r| &r.id == cid))
                            .map(|r| r.family.as_str())
                            .or_else(|| {
                                loose_tool_families_for_prompt(&req.prompt)
                                    .and_then(|families| families.first().copied())
                            })
                            .unwrap_or("files");
                        self.store.update_run_route(run_id, "planner", None)?;
                        self.record_audit(
                            run_id,
                            &req.user_id,
                            &req.client,
                            "ring_route",
                            json!({ "route": "planner", "recipes": candidates }),
                        )?;
                        self.emit_persisted(
                            run_id,
                            "route",
                            json!({
                                "run_id": run_id,
                                "kind": "planner",
                                "recipes": candidates,
                                "family": route_family,
                            }),
                        )?;

                        let has_delegation_bots = !eligible_delegation_bots(&self.personas)
                            .is_empty()
                            && prompt_requests_delegation(&req.prompt, &self.personas);
                        let lower_p = req.prompt.to_ascii_lowercase();
                        let needs_files_ext = candidates.iter().any(|c| {
                            self.recipes
                                .iter()
                                .any(|r| &r.id == c && r.family == "extract")
                        }) && (lower_p.contains("save")
                            || lower_p.contains("copy")
                            || lower_p.contains("desktop")
                            || lower_p.contains("documents"));
                        let mut extra_fams: Vec<&str> = Vec::new();
                        if needs_files_ext {
                            extra_fams.push("files");
                        }
                        if let Some(inferred_fams) = loose_tool_families_for_prompt(&req.prompt) {
                            for fam in inferred_fams {
                                if !extra_fams.contains(&fam) {
                                    extra_fams.push(fam);
                                }
                            }
                        }
                        let mut catalogue = planner_use_catalogue(
                            &req.prompt,
                            &candidates,
                            &routing_recipes,
                            &extra_fams,
                            has_delegation_bots,
                        );
                        let recipe_descs: Vec<(String, String)> = routing_recipes
                            .iter()
                            .filter(|r| r.valid && catalogue.iter().any(|c| c == &r.id))
                            .map(|r| (r.id.clone(), r.description.clone()))
                            .collect();

                        if self.config.executor == RingExecutorMode::Loop {
                            let (active_bot, task) = match at_mentions.as_slice() {
                                [(bot, task)] if !task.trim().is_empty() => {
                                    (bot.clone(), task.clone())
                                }
                                _ => (
                                    self.infer_active_bot_id(&req.prompt, &candidates),
                                    req.prompt.clone(),
                                ),
                            };
                            let (mem_section, _) =
                                self.load_prompt_memory(&req.user_id, Some(&active_bot), &task)?;
                            add_thread_doc_taint(&thread_ctx, &mut state);
                            let loop_catalogue = loop_tool_catalogue(
                                &req.prompt,
                                &candidates,
                                &routing_recipes,
                                &extra_fams,
                                has_delegation_bots,
                            );
                            let mut native = self.build_agent_turn(
                                &active_bot,
                                &task,
                                &mem_section,
                                Some(&thread_ctx),
                                &state,
                            );
                            // The usual tools plus any special ones this request points to.
                            if active_bot == "lead" {
                                let extra: Vec<String> = loop_catalogue
                                    .into_iter()
                                    .filter(|name| {
                                        self.tool_is_available(name)
                                            && !native
                                                .tools
                                                .iter()
                                                .any(|t| &t.function.name == name)
                                    })
                                    .collect();
                                native.tools.extend(self.loop_tools_for(&extra, Vec::new()));
                            }
                            self.emit_thinking(
                                run_id,
                                "plan",
                                "plan",
                                "Starting native tool loop.",
                            );
                            let Some((call, native)) = self
                                .start_native_loop(
                                    run_id, req, native, &mut state, cancel, started_at,
                                )
                                .await?
                            else {
                                return Ok(());
                            };
                            plan_entries.push(PlanEntry {
                                use_tool: call.name.clone(),
                                intent: format!("Use {} for the user's request", call.name),
                            });
                            native_first_call = Some(call);
                            native_loop = Some(native);
                        } else {
                            self.emit_thinking(
                                run_id,
                                "plan",
                                "plan",
                                &format!(
                                    "Selecting structured steps from constrained catalogue ({} options).",
                                    catalogue.len()
                                ),
                            );
                            plan_entries = {
                                let active_bot = self.infer_active_bot_id(&req.prompt, &candidates);
                                let (mut mem_section, _) = self.load_prompt_memory(
                                    &req.user_id,
                                    Some(&active_bot),
                                    &req.prompt,
                                )?;
                                if let Some(ref tnote) = thread_ctx_note {
                                    mem_section.push_str(tnote);
                                }
                                let run_llm = self.llm_for_run(run_id);
                                match call_plan(
                                    run_llm.as_ref(),
                                    &req.prompt,
                                    &recipe_descs,
                                    &catalogue,
                                    None,
                                    Some(&mem_section),
                                    &mut state.model_calls,
                                    &mut state.model_used,
                                )
                                .await
                                {
                                    Ok(entries) => entries,
                                    Err(err) => {
                                        if let Some(rejected) =
                                            extract_rejected_catalogue_tool(&err.message)
                                        {
                                            let active_bot_id = Self::resolve_chat_bot_id(
                                                &self.personas,
                                                req.bot_id.as_deref(),
                                                &req.prompt,
                                            );
                                            let persona_allows = self
                                                .personas
                                                .iter()
                                                .find(|p| p.id == active_bot_id)
                                                .is_some_and(|p| {
                                                    p.id == "lead"
                                                        || p.ring_tools
                                                            .iter()
                                                            .any(|t| t == &rejected)
                                                });
                                            let family_allows = extra_fams.iter().any(|f| {
                                                crate::ring::router::family_tools(f)
                                                    .contains(&rejected.as_str())
                                            });
                                            let candidate_allows =
                                                candidates.iter().any(|c| c == &rejected);
                                            let delegation_ok =
                                                rejected != "ask_agent" || has_delegation_bots;
                                            if (candidate_allows || family_allows)
                                                && persona_allows
                                                && delegation_ok
                                                && find_tool(&rejected).is_some()
                                                && !catalogue.iter().any(|c| c == &rejected)
                                            {
                                                catalogue.push(rejected.clone());
                                                call_plan(
                                                    run_llm.as_ref(),
                                                    &req.prompt,
                                                    &recipe_descs,
                                                    &catalogue,
                                                    Some(&format!(
                                                        "Tool '{rejected}' was admitted to the allowed catalogue; produce the plan now."
                                                    )),
                                                    Some(&mem_section),
                                                    &mut state.model_calls,
                                                    &mut state.model_used,
                                                )
                                                .await?
                                            } else {
                                                return Err(err);
                                            }
                                        } else {
                                            return Err(err);
                                        }
                                    }
                                }
                            };
                        }

                        let tentative = self.expand_plan_entries_with_recipes(
                            &plan_entries,
                            &BTreeMap::new(),
                            &available_roots,
                            &req.prompt,
                            &state.taint,
                            0,
                            true,
                            false,
                            &mut Vec::new(),
                        )?;
                        if tentative.steps.len() > self.config.max_plan_steps {
                            let feedback = format!(
                            "Your previous plan expanded to {} steps, exceeding max_plan_steps ({}). Return fewer entries so total expanded steps <= {}.",
                            tentative.steps.len(),
                            self.config.max_plan_steps,
                            self.config.max_plan_steps
                        );
                            plan_entries = {
                                let active_bot = self.infer_active_bot_id(&req.prompt, &candidates);
                                let (mem_section, _) = self.load_prompt_memory(
                                    &req.user_id,
                                    Some(&active_bot),
                                    &req.prompt,
                                )?;
                                let run_llm = self.llm_for_run(run_id);
                                call_plan(
                                    run_llm.as_ref(),
                                    &req.prompt,
                                    &recipe_descs,
                                    &catalogue,
                                    Some(&feedback),
                                    Some(&mem_section),
                                    &mut state.model_calls,
                                    &mut state.model_used,
                                )
                                .await?
                            };
                        }
                        if self.config.executor != RingExecutorMode::Loop
                            && crate::ring::router::has_external_destination(&req.prompt)
                            && !plan_entries.iter().any(|e| e.use_tool == "cannot_do")
                        {
                            plan_entries.push(PlanEntry {
                            use_tool: "cannot_do".to_owned(),
                            intent: "Cannot reach the external destination from here; it needs an online upload the agent cannot perform."
                                .to_owned(),
                        });
                        }
                    }
                    Route::Chat if agent_loop && at_mentions.len() < 2 => {
                        let (bot_id, task) = at_mentions
                            .first()
                            .cloned()
                            .or_else(|| match_explicit_delegation(&req.prompt, &self.personas))
                            .unwrap_or_else(|| {
                                let bot = Self::resolve_chat_bot_id(
                                    &self.personas,
                                    req.bot_id.as_deref(),
                                    &req.prompt,
                                );
                                (bot, req.prompt.clone())
                            });
                        let task = if task.trim().is_empty() {
                            req.prompt.clone()
                        } else {
                            task
                        };
                        plan_source = PlanSource::Planner;
                        routed_kind = "chat";
                        self.store.update_run_route(run_id, routed_kind, None)?;
                        self.record_audit(
                            run_id,
                            &req.user_id,
                            &req.client,
                            "ring_route",
                            json!({ "route": routed_kind, "recipes": [], "bot_id": bot_id }),
                        )?;
                        self.emit_persisted(
                            run_id,
                            "route",
                            json!({
                                "run_id": run_id,
                                "kind": routed_kind,
                                "recipes": [],
                                "family": "chat",
                                "bot_id": bot_id,
                            }),
                        )?;
                        let fresh_start = is_greeting_or_identity_reset(&req.prompt);
                        if !fresh_start {
                            add_thread_doc_taint(&thread_ctx, &mut state);
                        }
                        let (memory, _) =
                            self.load_prompt_memory(&req.user_id, Some(&bot_id), &task)?;
                        let native = self.build_agent_turn(
                            &bot_id,
                            &task,
                            &memory,
                            (!fresh_start).then_some(&thread_ctx),
                            &state,
                        );
                        let Some((call, native)) = self
                            .start_native_loop(run_id, req, native, &mut state, cancel, started_at)
                            .await?
                        else {
                            return Ok(());
                        };
                        plan_entries.push(PlanEntry {
                            use_tool: call.name.clone(),
                            intent: format!("Use {} for the user's request", call.name),
                        });
                        native_first_call = Some(call);
                        native_loop = Some(native);
                    }
                    Route::Chat => {
                        if at_mentions.len() == 1
                            && !has_group_intent(&req.prompt)
                            && !Self::prompt_calls_for_specialist_tools(
                                at_mentions[0].1.trim(),
                            )
                        {
                            // Conceptual @mention: answer directly as the first-mentioned
                            // specialist using the cleaned task string instead of raw
                            // @Lead boilerplate (zero-handle delegation fabricates file args).
                            let direct_bot = at_mentions[0].0.clone();
                            let direct_task = at_mentions[0].1.trim();
                            let chat_prompt = if direct_task.is_empty() {
                                req.prompt.as_str()
                            } else {
                                direct_task
                            };
                            let direct_persona = self.personas.iter().find(|p| p.id == direct_bot);
                            let (direct_mem, _) = self.load_prompt_memory(
                                &req.user_id,
                                Some(&direct_bot),
                                chat_prompt,
                            )?;
                            let direct_mem_opt =
                                (!direct_mem.trim().is_empty()).then_some(direct_mem.as_str());
                            let (kb_evidence, kb_context) =
                                self.chat_kb_snippets(run_id, req, chat_prompt).await;
                            let base_ev =
                                build_factual_evidence(&state.facts, &state.step_outputs);
                            let evidence = if kb_evidence.is_empty() {
                                base_ev
                            } else {
                                format!("{base_ev}\n{kb_evidence}")
                            };
                            let capability_ctx = if kb_context.trim().is_empty() {
                                direct_persona
                                    .map(|p| {
                                        let desc = p.description.trim();
                                        let tools = if p.ring_tools.is_empty() {
                                            "conversation".to_owned()
                                        } else {
                                            p.ring_tools.join(", ")
                                        };
                                        format!(
                                            "You are responding directly as {name} ({desc}; tools: {tools}; supported document types: PDF, Word .docx, Excel .xlsx, CSV, Markdown, plain text, logs, and images). For general, writing, or creative requests that need no local files or tools, fulfill the request helpfully in your voice instead of refusing. Still never invent file names, numbers, or actions that did not occur.",
                                            name = p.name
                                        )
                                    })
                                    .unwrap_or_default()
                            } else {
                                kb_context
                            };
                            let _ = self.store.update_run_route(run_id, "chat", None);
                            let verify_numerals = Self::should_verify_numerals(
                                !state.facts.is_empty(),
                                !state.step_outputs.is_empty(),
                                !kb_evidence.is_empty(),
                            );
                            let summary = self
                                .call_verified_prose(
                                    run_id,
                                    "chat",
                                    chat_prompt,
                                    &capability_ctx,
                                    &evidence,
                                    direct_mem_opt,
                                    direct_persona,
                                    verify_numerals,
                                    &mut state,
                                )
                                .await?;
                            let done_status = if is_apology_or_refusal_only(&summary, false) {
                                DoneStatus::Partial
                            } else {
                                DoneStatus::Completed
                            };
                            return self
                                .finish_done_with_bot(
                                    run_id,
                                    req,
                                    done_status,
                                    &summary,
                                    Vec::new(),
                                    &state,
                                    None,
                                    started_at,
                                    Some(&direct_bot),
                                )
                                .await;
                        }
                        if !at_mentions.is_empty() {
                            // The selected bot stays primary while mentioned coworkers
                            // are delegated to: the turn summary and memory stay scoped
                            // to the requester's bot, not "lead".
                            let primary_bot = Self::resolve_chat_bot_id(
                                &self.personas,
                                req.bot_id.as_deref(),
                                &req.prompt,
                            );
                            let mut effective_mentions = at_mentions.clone();
                            if effective_mentions.len() == 1 && has_group_intent(&req.prompt) {
                                let first_id = effective_mentions[0].0.clone();
                                let partner = if primary_bot != first_id && primary_bot != "lead" {
                                    Some(primary_bot.clone())
                                } else {
                                    self.personas
                                        .iter()
                                        .find(|p| p.id != "lead" && p.id != first_id)
                                        .map(|p| p.id.clone())
                                };
                                if let Some(partner_id) = partner {
                                    let task = effective_mentions[0].1.clone();
                                    effective_mentions.push((partner_id, task));
                                }
                            }
                            if effective_mentions.len() > MAX_COWORKER_REPLIES {
                                let skipped_note = format_skipped_mentions_note(
                                    &effective_mentions[MAX_COWORKER_REPLIES..],
                                    &self.personas,
                                );
                                let _ = self.emit_persisted(
                                    run_id,
                                    "thinking",
                                    json!({
                                        "run_id": run_id,
                                        "step_id": "route",
                                        "text": &skipped_note,
                                    }),
                                );
                                let _ = self.record_audit(
                                    run_id,
                                    &req.user_id,
                                    &req.client,
                                    "ring_mentions_capped",
                                    json!({ "note": &skipped_note }),
                                );
                            }
                            let capped: Vec<(String, String)> = effective_mentions
                                .iter()
                                .take(MAX_COWORKER_REPLIES)
                                .cloned()
                                .collect();
                            routed_kind = "planner";
                            plan_source = PlanSource::Planner;
                            routed_recipes.push("ask_agent".to_owned());
                            let steps: Vec<RecipeStepDef> = capped
                                .iter()
                                .enumerate()
                                .map(|(idx, (bot_id, task))| {
                                    let mut args_map = BTreeMap::new();
                                    args_map.insert("bot_id".to_owned(), json!(bot_id));
                                    args_map.insert("task".to_owned(), json!(task));
                                    args_map.insert("inputs".to_owned(), json!([]));
                                    RecipeStepDef {
                                        id: format!("mention_{}", idx + 1),
                                        tool: "ask_agent".to_owned(),
                                        title: format!(
                                            "Ask {bot_id}: {}",
                                            task.chars().take(48).collect::<String>()
                                        ),
                                        args: args_map,
                                        fill: Vec::new(),
                                        hint: None,
                                        context: Vec::new(),
                                        agent: Some(primary_bot.clone()),
                                        on_error: "continue".to_owned(),
                                        effect: Some(Effect::Meta),
                                        only_when_slot: None,
                                        only_when_nonempty: None,
                                    }
                                })
                                .collect();
                            let selected_recipe = Recipe {
                                id: "delegate_mentions".to_owned(),
                                title: "Route @mention group request".to_owned(),
                                description:
                                    "Route @mentioned coworkers with A11 max-2 reply guard."
                                        .to_owned(),
                                family: "agents".to_owned(),
                                priority: 50,
                                matcher: RecipeMatch {
                                    any: vec![".*".to_owned()],
                                    all: Vec::new(),
                                    none: Vec::new(),
                                    examples: Vec::new(),
                                    verbs: Vec::new(),
                                },
                                slots: BTreeMap::new(),
                                steps,
                                finish: None,
                                valid: true,
                                compiled_any: Vec::new(),
                                compiled_all: Vec::new(),
                                compiled_none: Vec::new(),
                            };
                            adhoc_recipes
                                .insert(selected_recipe.id.clone(), selected_recipe.clone());
                            plan_entries.push(PlanEntry {
                                use_tool: selected_recipe.id.clone(),
                                intent: req.prompt.clone(),
                            });
                            self.store.update_run_route(
                                run_id,
                                routed_kind,
                                Some(&selected_recipe.id),
                            )?;
                            self.record_audit(
                                run_id,
                                &req.user_id,
                                &req.client,
                                "ring_route",
                                json!({ "route": routed_kind, "recipes": &routed_recipes }),
                            )?;
                            self.emit_persisted(
                                run_id,
                                "route",
                                json!({
                                    "run_id": run_id,
                                    "kind": routed_kind,
                                    "recipes": &routed_recipes,
                                    "family": selected_recipe.family,
                                }),
                            )?;
                        } else if let Some((bot_id, task)) =
                            match_explicit_delegation(&req.prompt, &self.personas)
                        {
                            if !Self::prompt_calls_for_specialist_tools(&req.prompt) {
                                // Pure conceptual/analytical/advisory question naming a
                                // specialist: answer directly as that specialist instead of
                                // routing through ask_agent micro-planning.
                                let direct_persona = self.personas.iter().find(|p| p.id == bot_id);
                                let (direct_mem, _) = self.load_prompt_memory(
                                    &req.user_id,
                                    Some(&bot_id),
                                    &req.prompt,
                                )?;
                                let direct_mem_opt =
                                    (!direct_mem.trim().is_empty()).then_some(direct_mem.as_str());
                                let (kb_evidence, kb_context) =
                                    self.chat_kb_snippets(run_id, req, &req.prompt).await;
                                let base_ev = build_factual_evidence(
                                    &state.facts,
                                    &state.step_outputs,
                                );
                                let evidence = if kb_evidence.is_empty() {
                                    base_ev
                                } else {
                                    format!("{base_ev}\n{kb_evidence}")
                                };
                                let verify_numerals = Self::should_verify_numerals(
                                    !state.facts.is_empty(),
                                    !state.step_outputs.is_empty(),
                                    !kb_evidence.is_empty(),
                                );
                                let summary = self
                                    .call_verified_prose(
                                        run_id,
                                        "chat",
                                        &req.prompt,
                                        &kb_context,
                                        &evidence,
                                        direct_mem_opt,
                                        direct_persona,
                                        verify_numerals,
                                        &mut state,
                                    )
                                    .await?;
                                return self
                                    .finish_done(
                                        run_id,
                                        req,
                                        DoneStatus::Completed,
                                        &summary,
                                        Vec::new(),
                                        &state,
                                        None,
                                        started_at,
                                    )
                                    .await;
                            }
                            let mut args_map = BTreeMap::new();
                            args_map.insert("bot_id".to_owned(), json!(bot_id));
                            args_map.insert("task".to_owned(), json!(task));
                            args_map.insert("inputs".to_owned(), json!([]));
                            let step_title = format!(
                                "Ask {bot_id}: {}",
                                task.chars().take(48).collect::<String>()
                            );
                            routed_kind = "planner";
                            plan_source = PlanSource::Planner;
                            routed_recipes.push("ask_agent".to_owned());
                            let primary_bot = Self::resolve_chat_bot_id(
                                &self.personas,
                                req.bot_id.as_deref(),
                                &req.prompt,
                            );
                            let selected_recipe = Recipe {
                                id: "delegate_direct".to_owned(),
                                title: format!("Ask {bot_id}"),
                                description: "Delegate a bounded task to a specialist bot."
                                    .to_owned(),
                                family: "agents".to_owned(),
                                priority: 50,
                                matcher: RecipeMatch {
                                    any: vec![".*".to_owned()],
                                    all: Vec::new(),
                                    none: Vec::new(),
                                    examples: Vec::new(),
                                    verbs: Vec::new(),
                                },
                                slots: BTreeMap::new(),
                                steps: vec![RecipeStepDef {
                                    id: "ask".to_owned(),
                                    tool: "ask_agent".to_owned(),
                                    title: step_title,
                                    args: args_map,
                                    fill: Vec::new(),
                                    hint: None,
                                    context: Vec::new(),
                                    agent: Some(primary_bot),
                                    on_error: "abort".to_owned(),
                                    effect: Some(Effect::Meta),
                                    only_when_slot: None,
                                    only_when_nonempty: None,
                                }],
                                finish: None,
                                valid: true,
                                compiled_any: Vec::new(),
                                compiled_all: Vec::new(),
                                compiled_none: Vec::new(),
                            };
                            adhoc_recipes
                                .insert(selected_recipe.id.clone(), selected_recipe.clone());
                            plan_entries.push(PlanEntry {
                                use_tool: selected_recipe.id.clone(),
                                intent: req.prompt.clone(),
                            });
                            self.store.update_run_route(
                                run_id,
                                routed_kind,
                                Some(&selected_recipe.id),
                            )?;
                            self.record_audit(
                                run_id,
                                &req.user_id,
                                &req.client,
                                "ring_route",
                                json!({ "route": routed_kind, "recipes": &routed_recipes }),
                            )?;
                            self.emit_persisted(
                                run_id,
                                "route",
                                json!({
                                    "run_id": run_id,
                                    "kind": routed_kind,
                                    "recipes": &routed_recipes,
                                    "family": selected_recipe.family,
                                }),
                            )?;
                        } else {
                            self.store.update_run_route(run_id, "chat", None)?;
                            self.record_audit(
                                run_id,
                                &req.user_id,
                                &req.client,
                                "ring_route",
                                json!({ "route": "chat", "recipes": [] }),
                            )?;
                            self.emit_persisted(
                                run_id,
                                "route",
                                json!({
                                    "run_id": run_id,
                                    "kind": "chat",
                                    "recipes": [],
                                    "family": "chat",
                                }),
                            )?;
                            let active_bot = Self::resolve_chat_bot_id(
                                &self.personas,
                                req.bot_id.as_deref(),
                                &req.prompt,
                            );
                            let persona_opt = self.personas.iter().find(|p| p.id == active_bot);
                            let (mem_ctx, _) = self.load_prompt_memory(
                                &req.user_id,
                                Some(&active_bot),
                                &req.prompt,
                            )?;
                            let mem_opt = (!mem_ctx.trim().is_empty()).then_some(mem_ctx.as_str());
                            let tctx_str = thread_ctx_note.as_deref().unwrap_or("");
                            let base_ev =
                                build_factual_evidence(&state.facts, &state.step_outputs);
                            let (kb_evidence, kb_context) =
                                self.chat_kb_snippets(run_id, req, &req.prompt).await;
                            let evidence = if kb_evidence.is_empty() {
                                base_ev
                            } else {
                                format!("{base_ev}\n{kb_evidence}")
                            };
                            let context_text = if kb_context.is_empty() {
                                tctx_str.to_owned()
                            } else if tctx_str.is_empty() {
                                kb_context
                            } else {
                                format!("{tctx_str}\n{kb_context}")
                            };
                            let verify_numerals = Self::should_verify_numerals(
                                !state.facts.is_empty(),
                                !state.step_outputs.is_empty(),
                                !kb_evidence.is_empty(),
                            );
                            let summary = self
                                .call_verified_prose(
                                    run_id,
                                    "chat",
                                    &req.prompt,
                                    &context_text,
                                    &evidence,
                                    mem_opt,
                                    persona_opt,
                                    verify_numerals,
                                    &mut state,
                                )
                                .await?;
                            return self
                                .finish_done(
                                    run_id,
                                    req,
                                    DoneStatus::Completed,
                                    &summary,
                                    Vec::new(),
                                    &state,
                                    None,
                                    started_at,
                                )
                                .await;
                        }
                    }
                    Route::Recipe(recipe_id) => {
                        // Belt-and-suspenders: never hard-fail on sentinel "freeform".
                        if recipe_id.trim().eq_ignore_ascii_case("freeform") {
                            let active_bot = Self::resolve_chat_bot_id(
                                &self.personas,
                                req.bot_id.as_deref(),
                                &req.prompt,
                            );
                            let persona_opt = self.personas.iter().find(|p| p.id == active_bot);
                            let (mem_ctx, _) = self.load_prompt_memory(
                                &req.user_id,
                                Some(&active_bot),
                                &req.prompt,
                            )?;
                            let mem_opt = (!mem_ctx.trim().is_empty()).then_some(mem_ctx.as_str());
                            let summary = self
                                .call_verified_prose(
                                    run_id,
                                    "chat",
                                    &req.prompt,
                                    thread_ctx_note.as_deref().unwrap_or(""),
                                    &build_factual_evidence(&state.facts, &state.step_outputs),
                                    mem_opt,
                                    persona_opt,
                                    false,
                                    &mut state,
                                )
                                .await?;
                            return self
                                .finish_done(
                                    run_id,
                                    req,
                                    DoneStatus::Completed,
                                    &summary,
                                    Vec::new(),
                                    &state,
                                    None,
                                    started_at,
                                )
                                .await;
                        }
                        let selected_recipe = self
                            .recipes
                            .iter()
                            .find(|r| r.id == recipe_id)
                            .cloned()
                            .ok_or_else(|| {
                                RingError::not_found(
                                    "recipe_not_found",
                                    format!("recipe '{recipe_id}' not found"),
                                )
                            })?;
                        routed_recipes.push(selected_recipe.id.clone());
                        plan_entries.push(PlanEntry {
                            use_tool: selected_recipe.id.clone(),
                            intent: req.prompt.clone(),
                        });
                        self.store.update_run_route(
                            run_id,
                            routed_kind,
                            Some(&selected_recipe.id),
                        )?;
                        self.record_audit(
                            run_id,
                            &req.user_id,
                            &req.client,
                            "ring_route",
                            json!({ "route": routed_kind, "recipes": &routed_recipes }),
                        )?;
                        self.emit_persisted(
                            run_id,
                            "route",
                            json!({
                                "run_id": run_id,
                                "kind": routed_kind,
                                "recipes": &routed_recipes,
                                "family": selected_recipe.family,
                            }),
                        )?;
                    }
                }
            }

            let expanded = self.expand_plan_entries_with_recipes(
                &plan_entries,
                &adhoc_recipes,
                &available_roots,
                &req.prompt,
                &state.taint,
                0,
                true,
                false,
                &mut state.remaining,
            )?;

            if expanded.steps.len() > self.config.max_plan_steps {
                return Err(RingError::new(
                    "plan_too_long",
                    format!(
                        "plan has {} steps, max is {}",
                        expanded.steps.len(),
                        self.config.max_plan_steps
                    ),
                ));
            }

            state.instances = expanded.instances;
            state.step_meta = expanded.step_meta;
            let mut steps = expanded.steps;
            if let Some(call) = native_first_call.take() {
                let step = steps
                    .first_mut()
                    .filter(|step| step.tool == call.name)
                    .ok_or_else(|| RingError::internal("native loop plan lost its first tool"))?;
                step.args = call.arguments;
                step.fill.clear();
                step.title = tool_step_title(&step.tool, &step.args);
                if let Some(native) = native_loop.as_ref() {
                    step.agent = native.bot_id.clone();
                }
            }
            for src_pin in expanded.extra_pins.source_root {
                if !extra_pins.source_root.iter().any(|p| p == &src_pin) {
                    extra_pins.source_root.push(src_pin);
                }
            }
            state.extra_pins = extra_pins.clone();
            state.plan_version = state.plan_version.max(1);

            // Phase 1: pinned slots for ALL instances before any tool runs (C8.2, S3).
            let pins = self
                .fill_all_pinned_slots(
                    run_id,
                    req,
                    &adhoc_recipes,
                    &available_roots,
                    plan_source == PlanSource::Planner,
                    &extra_pins,
                    0,
                    &mut state,
                    &mut steps,
                )
                .await?;

            let plan_slots = build_plan_slots(
                &state.instances,
                &state.slots,
                &self.recipes,
                &adhoc_recipes,
                routed_recipes.first().map(String::as_str),
            );
            plan = Plan {
                plan_id: PlanId::new().0,
                run_id: run_id.to_owned(),
                revision: 1,
                source: plan_source,
                goal: req.prompt.clone(),
                pins,
                steps,
                slots: plan_slots,
            };

            let audit_steps: Vec<Value> = plan
                .steps
                .iter()
                .map(|s| {
                    json!({
                        "id": s.id,
                        "tool": s.tool,
                        "effect": s.effect,
                        "tier": s.tier,
                    })
                })
                .collect();
            self.record_audit(
                run_id,
                &req.user_id,
                &req.client,
                "ring_plan",
                json!({
                    "plan_id": plan.plan_id,
                    "revision": plan.revision,
                    "source": plan.source.as_str(),
                    "pins": plan.pins,
                    "steps": audit_steps,
                }),
            )?;
            let mut plan_for_event = plan.clone();
            if native_loop.is_some() {
                for step in &mut plan_for_event.steps {
                    step.args = mask_tool_argument_leaves(&step.args);
                }
            }
            let mut plan_ev_payload = json!({ "run_id": run_id, "plan": plan_for_event });
            if !expanded.cannot_do_lines.is_empty() {
                if let Some(obj) = plan_ev_payload.as_object_mut() {
                    obj.insert("cannot_do".into(), json!(expanded.cannot_do_lines));
                }
            }
            self.emit_persisted(run_id, "plan", plan_ev_payload)?;
            self.register_live_plan(run_id, &plan, &state);
            self.emit_checkpoint(run_id, RunStatus::Running, &plan, &state, "plan")?;

            // If all entries were `cannot_do` or all instances failed slot resolution -> finish Partial with 0 tool calls.
            let any_pending = plan.steps.iter().any(|s| s.status == StepStatus::Pending);
            if !any_pending {
                let msg = if state.remaining.is_empty() && plan.steps.is_empty() {
                    "Nothing to execute.".to_owned()
                } else {
                    // Fix2/P2: plain-English summary; raw `cannot_do` titles
                    // stay in `remaining`/step details, not the chat reply.
                    let done = plan
                        .steps
                        .iter()
                        .filter(|s| s.status == StepStatus::Done)
                        .count();
                    Self::partial_run_summary(done, plan.steps.len(), &state.remaining)
                };
                return self
                    .finish_done(
                        run_id,
                        req,
                        DoneStatus::Partial,
                        &msg,
                        state.remaining.clone(),
                        &state,
                        Some(&plan),
                        started_at,
                    )
                    .await;
            }
        } else {
            let run = self
                .store
                .get_run(run_id)?
                .ok_or_else(|| RingError::not_found("run_not_found", "run disappeared"))?;
            let plan_json = run
                .plan_json
                .as_deref()
                .ok_or_else(|| RingError::new("not_resumable", "interrupted run has no plan"))?;
            plan = serde_json::from_str(plan_json)
                .map_err(|e| RingError::internal(format!("corrupt plan_json: {e}")))?;
            state = run
                .state_json
                .as_deref()
                .map(serde_json::from_str)
                .transpose()
                .map_err(|e| RingError::internal(format!("corrupt state_json: {e}")))?
                .unwrap_or_default();

            // Reconstruct legacy instance metadata if checkpoint predates RING-12.
            if state.instances.is_empty() && !plan.steps.is_empty() {
                let fallback_rid = run
                    .recipe_id
                    .clone()
                    .or_else(|| plan.steps.first().and_then(|s| s.recipe.clone()));
                state.instances.push(PlanInstanceMeta {
                    prefix: "a".to_owned(),
                    recipe_id: fallback_rid.clone(),
                    intent: req.prompt.clone(),
                    started: plan.steps.iter().any(|s| s.status != StepStatus::Pending),
                    missing_slot_reason: None,
                });
                let rec_opt = fallback_rid
                    .as_deref()
                    .and_then(|rid| self.recipes.iter().find(|r| r.id == rid));
                for st in &plan.steps {
                    let local_id = st.id.strip_prefix("a.").unwrap_or(&st.id).to_owned();
                    let rstep_opt = rec_opt.and_then(|r| r.steps.iter().find(|x| x.id == local_id));
                    state.step_meta.insert(
                        st.id.clone(),
                        PlannedStepMeta {
                            step_id: st.id.clone(),
                            instance: "a".to_owned(),
                            recipe_step_id: local_id,
                            on_error: rstep_opt
                                .map(|x| x.on_error.clone())
                                .unwrap_or_else(|| "abort".to_owned()),
                            hint: rstep_opt.and_then(|x| x.hint.clone()),
                            context: rstep_opt.map(|x| x.context.clone()).unwrap_or_default(),
                            planned_before_taint: true,
                            is_loose: st.recipe.is_none(),
                        },
                    );
                }
            }

            // Any step that was waiting for approval returns to pending so it asks again (A6).
            for s in &mut plan.steps {
                if s.status == StepStatus::WaitingApproval || s.status == StepStatus::Running {
                    s.status = StepStatus::Pending;
                }
            }
            self.register_live_plan(run_id, &plan, &state);
        }

        let mut schema_ctx = SchemaCtx {
            handles: state.handles.clone(),
            next_handle: state.next_handle,
            from_model_fill: false,
            messages: state.messages.clone(),
            next_msg_handle: state.next_msg_handle,
            contacts: state.contacts.clone(),
            next_contact_handle: state.next_contact_handle,
            drafts: Vec::new(),
            allowed_bots: eligible_delegation_bots(&self.personas),
            tables: state.tables.clone(),
            next_table: state.next_table,
            available_roots: self.roots.available_names(),
            roots: Some(Arc::clone(&self.roots)),
        };

        let today_str = Local::now().format("%Y-%m-%d").to_string();

        loop {
            if cancel.is_cancelled() {
                return self
                    .handle_cancelled(run_id, req, &plan, &state, started_at)
                    .await;
            }

            let Some((step_id, inst_prefix, needs_phase2)) =
                self.claim_next_pending_or_start_instance(run_id, &mut plan, &mut state)?
            else {
                if let Some(native) = native_loop.as_mut() {
                    match self
                        .native_loop_turn(run_id, native, &mut state, &plan.pins, cancel)
                        .await?
                    {
                        NativeLoopTurn::Cancelled => continue,
                        NativeLoopTurn::Prose(text) => {
                            if let Some(nudge) = needs_locator_read_nudge(&req.prompt, native) {
                                native.locator_nudge_used = true;
                                native.messages.push(ChatMessage::new(ChatRole::Assistant, text));
                                native.messages.push(ChatMessage::new(
                                    ChatRole::User,
                                    format!("{nudge}\nThe request is still: {}", native.task),
                                ));
                                continue;
                            }
                            return self
                                .finish_native_loop_prose(
                                    run_id,
                                    req,
                                    &text,
                                    native,
                                    &state,
                                    Some(&plan),
                                    started_at,
                                )
                                .await;
                        }
                        NativeLoopTurn::Stop(message) => {
                            state.remaining.push(message.clone());
                            return self
                                .finish_done(
                                    run_id,
                                    req,
                                    DoneStatus::Partial,
                                    &message,
                                    state.remaining.clone(),
                                    &state,
                                    Some(&plan),
                                    started_at,
                                )
                                .await;
                        }
                        NativeLoopTurn::Tool(call) => {
                            let available_roots = self.roots.available_names();
                            let planned_before_taint = !state
                                .taint
                                .iter()
                                .any(|taint| taint.level == TaintLevel::Content);
                            let mut expanded = self.expand_plan_entries_with_recipes(
                                &[PlanEntry {
                                    use_tool: call.name.clone(),
                                    intent: format!("Use {} for the user's request", call.name),
                                }],
                                &adhoc_recipes,
                                &available_roots,
                                &req.prompt,
                                &state.taint,
                                state.instances.len(),
                                planned_before_taint,
                                false,
                                &mut Vec::new(),
                            )?;
                            let mut step = expanded.steps.pop().ok_or_else(|| {
                                RingError::internal("native loop tool did not expand")
                            })?;
                            step.args = call.arguments;
                            step.fill.clear();
                            step.title = tool_step_title(&step.tool, &step.args);
                            for root in expanded.extra_pins.source_root {
                                if !plan.pins.source_root.contains(&root) {
                                    plan.pins.source_root.push(root.clone());
                                }
                                if !state.extra_pins.source_root.contains(&root) {
                                    state.extra_pins.source_root.push(root);
                                }
                            }
                            state.instances.extend(expanded.instances);
                            state.step_meta.extend(expanded.step_meta);
                            step.agent = native.bot_id.clone();
                            plan.steps.push(step);
                            self.sync_to_live_plan(run_id, &mut plan, &mut state);
                            self.emit_checkpoint(
                                run_id,
                                RunStatus::Running,
                                &plan,
                                &state,
                                "loop",
                            )?;
                            continue;
                        }
                    }
                }
                break;
            };

            // Phase 2: fill non-pinned slots when an instance's first runnable step starts (C8.2).
            if needs_phase2 {
                let mut tmp_plan = plan.clone();
                let mut tmp_state = state.clone();
                let skipped_instance_msg = self
                    .fill_instance_other_slots(
                        req,
                        &inst_prefix,
                        &adhoc_recipes,
                        &schema_ctx,
                        &mut tmp_state,
                        &mut tmp_plan,
                        &today_str,
                    )
                    .await?;
                self.merge_phase2_into_live(
                    run_id,
                    &inst_prefix,
                    tmp_state.slots.get(&inst_prefix),
                    &tmp_plan,
                    &mut plan,
                    &mut state,
                )?;
                if let Some(need_msg) = skipped_instance_msg {
                    state.remaining.push(need_msg);
                    self.emit_checkpoint(run_id, RunStatus::Running, &plan, &state, &step_id)?;
                    continue;
                }
            }

            let Some(step_idx) =
                self.claim_step_running(run_id, &step_id, &mut plan, &mut state)?
            else {
                continue;
            };

            let step_meta =
                state
                    .step_meta
                    .get(&step_id)
                    .cloned()
                    .unwrap_or_else(|| PlannedStepMeta {
                        step_id: step_id.clone(),
                        instance: inst_prefix.clone(),
                        recipe_step_id: step_id
                            .strip_prefix(&format!("{inst_prefix}."))
                            .unwrap_or(&step_id)
                            .to_owned(),
                        on_error: "abort".to_owned(),
                        hint: Some(plan.steps[step_idx].title.clone()),
                        context: Vec::new(),
                        planned_before_taint: true,
                        is_loose: plan.steps[step_idx].recipe.is_none(),
                    });

            let step_recipe_id = plan.steps[step_idx].recipe.clone();
            let step_recipe_opt = step_recipe_id.as_deref().and_then(|rid| {
                self.recipes
                    .iter()
                    .find(|r| r.id == rid)
                    .or_else(|| adhoc_recipes.get(rid))
            });
            let mut recipe_step =
                self.resolve_step_def(&plan.steps[step_idx], &step_meta, step_recipe_opt);

            // Compose handles/artifacts into `email_draft` during multi-step/composed runs.
            let has_candidate_attachments =
                schema_ctx.handles.values().any(|r| !r.is_dir) || !state.run_artifacts.is_empty();
            if native_loop.is_none()
                && (plan.source == PlanSource::Planner || state.instances.len() > 1)
                && recipe_step.tool == "email_draft"
                && has_candidate_attachments
                && !plan.steps[step_idx]
                    .args
                    .as_object()
                    .is_some_and(|o| o.contains_key("attachments"))
                && !recipe_step.fill.iter().any(|k| k == "attachments")
            {
                recipe_step.fill.push("attachments".to_owned());
            }

            let slots_map = state.slots.get(&inst_prefix).cloned().unwrap_or_default();
            let empty_slot_defs = BTreeMap::new();
            let slot_defs = step_recipe_opt
                .map(|r| &r.slots)
                .unwrap_or(&empty_slot_defs);
            let scoped_outputs = instance_step_outputs(&state.step_outputs, &inst_prefix);
            let tctx = TemplateCtx {
                slots: &slots_map,
                slot_defs,
                step_outputs: &scoped_outputs,
                facts: &state.facts,
                run_user: &req.user_id,
                run_date: &today_str,
            };

            let tool_name = plan.steps[step_idx].tool.clone();
            let step_title = if step_meta.is_loose
                || step_recipe_opt.is_none()
                || step_meta.hint.as_deref() == Some(plan.steps[step_idx].title.as_str())
            {
                plan.steps[step_idx].title.clone()
            } else {
                render_string(&recipe_step.title, &tctx)
                    .unwrap_or_else(|_| plan.steps[step_idx].title.clone())
            };
            plan.steps[step_idx].title = step_title.clone();

            let mut rendered_args = match render_args_map(&recipe_step.args, &tctx) {
                Ok(v) => v,
                Err(e) => {
                    if self
                        .handle_step_failure_or_replan(
                            run_id,
                            req,
                            &mut plan,
                            &mut state,
                            step_idx,
                            &recipe_step,
                            &step_meta,
                            &e,
                        )
                        .await?
                    {
                        continue;
                    }
                    break;
                }
            };

            if step_recipe_id.as_deref() == Some("what_changed") && tool_name == "search_files" {
                if let Some(since_val) =
                    rendered_args.get("modified_after").and_then(|v| v.as_str())
                {
                    if let Some(date_str) = since_enum_to_date(since_val) {
                        if let Some(obj) = rendered_args.as_object_mut() {
                            obj.insert("modified_after".into(), Value::String(date_str));
                        }
                    }
                }
            }

            let step_agent = plan.steps[step_idx].agent.clone();
            let frame_delegation = if step_agent != "lead" && tool_name != "ask_agent" {
                let dlg_id = DelegationId::new().0;
                self.emit_persisted(
                    run_id,
                    "delegation",
                    json!({
                        "run_id": run_id,
                        "delegation_id": dlg_id,
                        "parent_step_id": step_id,
                        "agent_path": [step_agent.clone()],
                        "bot_id": step_agent,
                        "task": step_title,
                        "status": "started",
                        "depth": 1,
                        "tokens_used": 0,
                        "report": Value::Null,
                    }),
                )?;
                Some(dlg_id)
            } else {
                None
            };

            self.record_audit(
                run_id,
                &req.user_id,
                &req.client,
                "ring_step_started",
                json!({
                    "step_id": step_id,
                    "tool": tool_name,
                    "agent_path": [plan.steps[step_idx].agent],
                    "args": redact_value(&rendered_args).sanitized,
                }),
            )?;
            self.emit_persisted(
                run_id,
                "step_started",
                json!({
                    "run_id": run_id,
                    "step_id": step_id,
                    "tool": tool_name,
                    "title": step_title,
                    "agent_path": [plan.steps[step_idx].agent],
                    "attempt": 1,
                }),
            )?;

            // Conditional steps: an unset/empty only_when_slot or empty only_when_nonempty
            // output ref means the step has nothing to act on and records done cleanly.
            let step_def_opt = step_recipe_opt
                .and_then(|rec| rec.steps.iter().find(|s| s.id == step_meta.recipe_step_id));
            let only_slot = step_def_opt.and_then(|s| s.only_when_slot.as_deref());
            if let Some(only_slot) = only_slot {
                let wanted = slots_map
                    .get(only_slot)
                    .is_some_and(|v| !(v.is_null() || v.as_str().is_some_and(str::is_empty)));
                if !wanted {
                    plan.steps[step_idx].status = StepStatus::Done;
                    self.record_audit(
                        run_id,
                        &req.user_id,
                        &req.client,
                        "ring_step_result",
                        json!({
                            "step_id": step_id,
                            "tool": tool_name,
                            "status": "done",
                            "skipped_optional": true,
                            "artifact_ids": [],
                            "taint_added": [],
                            "error": Value::Null,
                        }),
                    )?;
                    self.emit_persisted(
                        run_id,
                        "step_result",
                        json!({
                            "run_id": run_id,
                            "step_id": step_id,
                            "status": "done",
                            "summary": format!("not requested ({only_slot} empty)"),
                            "output_preview": Value::Null,
                            "artifacts": [],
                            "taint_added": [],
                            "duration_ms": 0,
                            "error": Value::Null,
                        }),
                    )?;
                    self.close_frame_delegation(
                        run_id,
                        req,
                        &step_id,
                        &step_agent,
                        &step_title,
                        &frame_delegation,
                        true,
                        &[],
                        None,
                    )?;
                    self.sync_to_live_plan(run_id, &mut plan, &mut state);
                    self.emit_checkpoint(run_id, RunStatus::Running, &plan, &state, &step_id)?;
                    continue;
                }
            }
            if let Some(nonempty_expr) = step_def_opt.and_then(|s| s.only_when_nonempty.as_deref())
            {
                if is_template_ref_empty(nonempty_expr, &tctx) {
                    let done_summary = if tool_name == "trash_files" {
                        "No duplicate files found".to_owned()
                    } else {
                        "nothing to do (empty)".to_owned()
                    };
                    state.step_outputs.insert(
                        step_id.clone(),
                        json!({
                            "ok": true,
                            "applied": 0,
                            "skipped_empty": true,
                            "summary": &done_summary,
                        }),
                    );
                    plan.steps[step_idx].status = StepStatus::Done;
                    self.record_audit(
                        run_id,
                        &req.user_id,
                        &req.client,
                        "ring_step_result",
                        json!({
                            "step_id": step_id,
                            "tool": tool_name,
                            "status": "done",
                            "skipped_empty": true,
                            "artifact_ids": [],
                            "taint_added": [],
                            "error": Value::Null,
                        }),
                    )?;
                    self.emit_persisted(
                        run_id,
                        "step_result",
                        json!({
                            "run_id": run_id,
                            "step_id": step_id,
                            "status": "done",
                            "summary": done_summary,
                            "output_preview": Value::Null,
                            "artifacts": [],
                            "taint_added": [],
                            "duration_ms": 0,
                            "error": Value::Null,
                        }),
                    )?;
                    self.close_frame_delegation(
                        run_id,
                        req,
                        &step_id,
                        &step_agent,
                        &step_title,
                        &frame_delegation,
                        true,
                        &[],
                        None,
                    )?;
                    self.sync_to_live_plan(run_id, &mut plan, &mut state);
                    self.emit_checkpoint(run_id, RunStatus::Running, &plan, &state, &step_id)?;
                    continue;
                }
            }

            // Check C7 rule 1: if a fill step needs file handles and none exist -> skipped ("nothing to do").
            if !recipe_step.fill.is_empty()
                && matches!(
                    tool_name.as_str(),
                    "move_files" | "copy_files" | "rename_files" | "trash_files"
                )
                && schema_ctx.handles.is_empty()
            {
                plan.steps[step_idx].status = StepStatus::Skipped;
                state.remaining.push(format!("{step_title}: nothing to do"));
                self.record_audit(
                    run_id,
                    &req.user_id,
                    &req.client,
                    "ring_step_result",
                    json!({
                        "step_id": step_id,
                        "tool": tool_name,
                        "status": "skipped",
                        "artifact_ids": [],
                        "taint_added": [],
                        "error": Value::Null,
                    }),
                )?;
                self.emit_persisted(
                    run_id,
                    "step_result",
                    json!({
                        "run_id": run_id,
                        "step_id": step_id,
                        "status": "skipped",
                        "summary": "nothing to do",
                        "output_preview": Value::Null,
                        "artifacts": [],
                        "taint_added": [],
                        "duration_ms": 0,
                        "error": Value::Null,
                    }),
                )?;
                self.close_frame_delegation(
                    run_id,
                    req,
                    &step_id,
                    &step_agent,
                    &step_title,
                    &frame_delegation,
                    true,
                    &[],
                    None,
                )?;
                self.sync_to_live_plan(run_id, &mut plan, &mut state);
                self.emit_checkpoint(run_id, RunStatus::Running, &plan, &state, &step_id)?;
                continue;
            }

            // Fast-fail steps requiring a file handle from prior search results when zero files matched.
            if !recipe_step.fill.is_empty()
                && recipe_step
                    .fill
                    .iter()
                    .any(|k| k == "file" || k == "files")
                && recipe_step
                    .context
                    .iter()
                    .any(|c| c.ends_with(".files") || c == "files")
                && schema_ctx.handles.is_empty()
                && state.user_attachments.is_empty()
                && state.run_artifacts.is_empty()
            {
                let err = RingError::not_found("no_matching_files", "no matching files found");
                self.close_frame_delegation(
                    run_id,
                    req,
                    &step_id,
                    &step_agent,
                    &step_title,
                    &frame_delegation,
                    false,
                    &[],
                    Some(AgentReportError {
                        code: err.code.to_owned(),
                        message: err.message.clone(),
                    }),
                )?;
                if self
                    .handle_step_failure_or_replan(
                        run_id,
                        req,
                        &mut plan,
                        &mut state,
                        step_idx,
                        &recipe_step,
                        &step_meta,
                        &err,
                    )
                    .await?
                {
                    continue;
                }
                if self.try_promote_recipe_failure_to_loop(
                    run_id,
                    req,
                    &plan,
                    &mut state,
                    &schema_ctx,
                    &tool_name,
                    &err.message,
                    &mut native_loop,
                )? {
                    continue;
                }
                break;
            }

            if !recipe_step.fill.is_empty() {
                let mut ctx_summary = build_fill_context_summary(
                    &recipe_step,
                    &inst_prefix,
                    plan.source == PlanSource::Planner,
                    &schema_ctx,
                    &state,
                );
                let mem_dest = if matches!(
                    tool_name.as_str(),
                    "move_files" | "copy_files" | "make_dir" | "search_files" | "memory_save"
                ) {
                    let active_bot = if step_agent.trim().is_empty() {
                        "lead"
                    } else {
                        step_agent.trim()
                    };
                    let (mem_section, preferred_dest) =
                        self.load_prompt_memory(&req.user_id, Some(active_bot), &req.prompt)?;
                    if !mem_section.trim().is_empty() {
                        ctx_summary.push_str("Memory:\n");
                        ctx_summary.push_str(&mem_section);
                        if !mem_section.ends_with('\n') {
                            ctx_summary.push('\n');
                        }
                    }
                    if let Some(ref dest_vp) = preferred_dest {
                        if recipe_step.fill.iter().any(|k| k == "dest") {
                            ctx_summary.push_str(&format!(
                                "Preferred destination directory from memory: {dest_vp} (set dest=\"{dest_vp}\" and group folder=\"\" to move files directly into {dest_vp})\n"
                            ));
                        }
                    }
                    preferred_dest
                } else {
                    None
                };
                let extra_handles = ExtraFillHandles {
                    artifacts: state.run_artifacts.clone(),
                    tables: schema_ctx.tables.keys().cloned().collect(),
                    user_attachments: state.user_attachments.clone(),
                    require_only_schema_required: step_meta.is_loose,
                };
                let run_llm = self.llm_for_run(run_id);
                match fill_args_with_run_handles(
                    run_llm.as_ref(),
                    &recipe_step,
                    &schema_ctx,
                    &req.prompt,
                    &ctx_summary,
                    &extra_handles,
                    &mut state.model_calls,
                    &mut state.model_used,
                )
                .await
                {
                    Ok(mut filled) => {
                        if matches!(tool_name.as_str(), "move_files" | "copy_files") {
                            normalize_move_dest_nesting(&mut filled, mem_dest.as_deref());
                        }
                        if tool_name == "extract_fields"
                            && plan.steps[step_idx].recipe.as_deref() == Some("doc_extract_answer")
                            && state
                                .slots
                                .get(&inst_prefix)
                                .and_then(|s| s.get("name_filter"))
                                .and_then(|v| v.as_str())
                                == Some("inv")
                        {
                            normalize_doc_extract_invoice_args(&mut filled, &schema_ctx);
                        }
                        if let (Some(base), Some(extra)) =
                            (rendered_args.as_object_mut(), filled.as_object())
                        {
                            for (k, v) in extra {
                                base.insert(k.clone(), v.clone());
                            }
                        }
                    }
                    Err(e) => {
                        self.close_frame_delegation(
                            run_id,
                            req,
                            &step_id,
                            &step_agent,
                            &step_title,
                            &frame_delegation,
                            false,
                            &[],
                            Some(AgentReportError {
                                code: e.code.to_owned(),
                                message: e.message.clone(),
                            }),
                        )?;
                        if self
                            .handle_step_failure_or_replan(
                                run_id,
                                req,
                                &mut plan,
                                &mut state,
                                step_idx,
                                &recipe_step,
                                &step_meta,
                                &e,
                            )
                            .await?
                        {
                            continue;
                        }
                        if self.try_promote_recipe_failure_to_loop(
                            run_id,
                            req,
                            &plan,
                            &mut state,
                            &schema_ctx,
                            &tool_name,
                            &e.message,
                            &mut native_loop,
                        )? {
                            continue;
                        }
                        break;
                    }
                }
                if tool_name == "make_docx" {
                    let ev = build_run_evidence(&req.prompt, &state.facts, &state.step_outputs);
                    let run_llm = self.llm_for_run(run_id);
                    let verif = verify_or_retry_make_docx_args(
                        run_llm.as_ref(),
                        &recipe_step,
                        &schema_ctx,
                        &req.prompt,
                        &ctx_summary,
                        &extra_handles,
                        &state.facts,
                        &ev,
                        &mut rendered_args,
                        &mut state.model_calls,
                        &mut state.model_used,
                    )
                    .await;
                    let _ = self.emit_persisted(
                        run_id,
                        "verifier",
                        json!({
                            "run_id": run_id,
                            "step_id": step_id,
                            "ok": verif.ok,
                            "unsupported": verif.unsupported,
                        }),
                    );
                }
            }

            let attachment_warnings =
                if tool_name == "email_draft" && rendered_args.get("attachments").is_some() {
                    filter_valid_email_draft_attachments(
                        &mut rendered_args,
                        &schema_ctx,
                        &state,
                        &self.roots,
                        self.artifacts.as_deref(),
                        &self.mail_config,
                    )
                } else {
                    Vec::new()
                };
            if !attachment_warnings.is_empty() {
                self.record_audit(
                    run_id,
                    &req.user_id,
                    &req.client,
                    "ring_step_warning",
                    json!({
                        "step_id": step_id,
                        "tool": tool_name,
                        "warnings": &attachment_warnings,
                    }),
                )?;
            }

            let step_timer = Instant::now();

            // Recompute step policy at execution time against live run taint (S3):
            // - Model-added steps must be re-validated if taint appeared after planning/replanning.
            // - `ask_agent` takes free-form delegated tasks filled after prior tainted steps, so it
            //   always requires Safe approval once Content taint is present.
            if !step_meta.planned_before_taint {
                if let Err(err) = validate_replanned_step(
                    plan.steps[step_idx].effect,
                    &tool_name,
                    step_recipe_id.as_deref(),
                    &state.taint,
                ) {
                    let cur_idx = plan
                        .steps
                        .iter()
                        .position(|s| s.id == step_id)
                        .unwrap_or(step_idx);
                    if let Some(native) = native_loop.as_mut() {
                        plan.steps[cur_idx].status = StepStatus::Failed;
                        if err.code == "pin_violation" || err.code == "policy_denied" {
                            self.record_audit(
                                run_id,
                                &req.user_id,
                                &req.client,
                                "ring_policy_denied",
                                json!({
                                    "step_id": step_id,
                                    "tool": tool_name,
                                    "rule": err.code,
                                    "detail": err.message,
                                }),
                            )?;
                        }
                        self.record_audit(
                            run_id,
                            &req.user_id,
                            &req.client,
                            "ring_step_result",
                            json!({
                                "step_id": step_id,
                                "tool": tool_name,
                                "status": "failed",
                                "artifact_ids": [],
                                "taint_added": [],
                                "error": { "code": err.code, "message": err.message },
                            }),
                        )?;
                        self.emit_persisted(
                            run_id,
                            "step_result",
                            json!({
                                "run_id": run_id,
                                "step_id": step_id,
                                "status": "failed",
                                "summary": err.message,
                                "output_preview": Value::Null,
                                "artifacts": [],
                                "taint_added": [],
                                "duration_ms": step_timer.elapsed().as_millis() as u64,
                                "error": { "code": err.code, "message": err.message },
                            }),
                        )?;
                        native.last_failure = Some(err.message.clone());
                        self.emit_native_tool_result(
                            run_id,
                            native,
                            &step_id,
                            &tool_name,
                            false,
                            Value::Null,
                            Some(&err.message),
                        )?;
                        self.sync_to_live_plan(run_id, &mut plan, &mut state);
                        self.emit_checkpoint(run_id, RunStatus::Running, &plan, &state, &step_id)?;
                        continue;
                    }
                    plan.steps[cur_idx].status = StepStatus::Denied;
                    state
                        .remaining
                        .push(format!("{step_title}: {}", err.message));
                    self.record_step_denied(
                        run_id,
                        req,
                        &step_id,
                        &tool_name,
                        err.code,
                        &err.message,
                        step_timer.elapsed().as_millis() as u64,
                    )?;
                    self.sync_to_live_plan(run_id, &mut plan, &mut state);
                    self.emit_checkpoint(run_id, RunStatus::Running, &plan, &state, &step_id)?;
                    continue;
                }
            }
            // A file the user named in their own message was chosen by them, not by content.
            let user_chose = user_named_file(
                &req.prompt,
                &tool_name,
                &plan.steps[step_idx].args,
                &state.handles,
            );
            plan.steps[step_idx].tier = tier_for_recipe_step(
                plan.steps[step_idx].effect,
                &tool_name,
                step_recipe_id.as_deref(),
                &state.taint,
                step_meta.planned_before_taint || user_chose,
            );

            // Pre-execution Safe tier approval for model-added Read/Artifact/Meta steps (S3).
            if plan.steps[step_idx].tier == Tier::Safe
                && !matches!(
                    plan.steps[step_idx].effect,
                    Effect::LocalWrite | Effect::Send
                )
                && req.mode != RunMode::DryRun
            {
                let safe_preview = json!({
                    "kind": "read_after_taint",
                    "tool": tool_name,
                    "args": redact_value(&rendered_args).sanitized,
                    "summary": step_title,
                });
                match self
                    .wait_for_ring_approval(
                        run_id,
                        req,
                        &step_id,
                        &tool_name,
                        plan.steps[step_idx].effect,
                        Tier::Safe,
                        &step_title,
                        &rendered_args,
                        &safe_preview,
                        &mut plan,
                        &mut state,
                        cancel,
                    )
                    .await?
                {
                    RingApprovalDecision::Proceed(_) => {}
                    RingApprovalDecision::Cancelled => {
                        if let Some(native) = native_loop.as_mut() {
                            native.last_failure = Some("run cancelled during approval".to_owned());
                            self.emit_native_tool_result(
                                run_id, native, &step_id, &tool_name, false, Value::Null,
                                Some("run cancelled during approval"),
                            )?;
                        }
                        return self
                            .handle_cancelled(run_id, req, &plan, &state, started_at)
                            .await;
                    }
                    RingApprovalDecision::Denied { err_code, err_msg } => {
                        let cur_idx = plan
                            .steps
                            .iter()
                            .position(|s| s.id == step_id)
                            .unwrap_or(step_idx);
                        plan.steps[cur_idx].status = StepStatus::Denied;
                        state.remaining.push(format!("{step_title}: {err_msg}"));
                        self.record_step_denied(
                            run_id,
                            req,
                            &step_id,
                            &tool_name,
                            err_code,
                            err_msg,
                            step_timer.elapsed().as_millis() as u64,
                        )?;
                        if let Some(native) = native_loop.as_mut() {
                            native.last_failure = Some(err_msg.to_owned());
                            // A refusal is final: never nudge the model to get there another way.
                            native.asked_other_route = true;
                            self.emit_native_tool_result(
                                run_id,
                                native,
                                &step_id,
                                &tool_name,
                                false,
                                Value::Null,
                                Some(&format!("{err_msg}. This was refused. Do not try to do it another way; say it was not done.")),
                            )?;
                            self.sync_to_live_plan(run_id, &mut plan, &mut state);
                            self.emit_checkpoint(
                                run_id,
                                RunStatus::Running,
                                &plan,
                                &state,
                                &step_id,
                            )?;
                            let message = "Approval was denied; no further tool calls were run.";
                            return self
                                .finish_done(
                                    run_id,
                                    req,
                                    DoneStatus::Partial,
                                    message,
                                    state.remaining.clone(),
                                    &state,
                                    Some(&plan),
                                    started_at,
                                )
                                .await;
                        }
                        self.sync_to_live_plan(run_id, &mut plan, &mut state);
                        self.emit_checkpoint(run_id, RunStatus::Running, &plan, &state, &step_id)?;
                        continue;
                    }
                }
            }

            if step_recipe_id.as_deref() == Some("doc_summary")
                && tool_name == "search_files"
                && folder_mentions(&req.prompt, &self.roots.available_names()).is_empty()
            {
                let all_roots: Vec<Value> = self
                    .roots
                    .available_names()
                    .into_iter()
                    .map(|r| Value::String(format!("{r}:/")))
                    .collect();
                if let Some(obj) = rendered_args.as_object_mut() {
                    if !obj.contains_key("roots") && all_roots.len() > 1 {
                        obj.insert("roots".to_owned(), Value::Array(all_roots));
                    }
                }
            }

            self.emit_thinking(run_id, &step_id, "step", &step_title);

            let call_id = native_loop
                .as_ref()
                .and_then(|native| native.pending_call_id.clone())
                .unwrap_or_else(|| {
                    format!("tc_{}", &uuid::Uuid::new_v4().simple().to_string()[..8])
                });
            let event_args = if native_loop.is_some() {
                mask_tool_argument_leaves(&rendered_args)
            } else {
                redact_and_cap_value(&rendered_args, 512)
            };
            self.emit_persisted(
                run_id,
                "tool_call",
                json!({
                    "run_id": run_id,
                    "id": call_id,
                    "name": tool_name,
                    "arguments": event_args,
                    "step_id": step_id,
                }),
            )?;

            // `what_changed` searches every available root among downloads, documents, desktop.
            let evidence = build_run_evidence(&req.prompt, &state.facts, &state.step_outputs);
            let has_content_taint = state.taint.iter().any(|t| t.level == TaintLevel::Content);
            let preview_outcome = if step_recipe_id.as_deref() == Some("what_changed")
                && tool_name == "search_files"
            {
                self.run_what_changed_search(
                    &rendered_args,
                    &plan.pins,
                    &mut schema_ctx,
                    run_id,
                    &step_id,
                    &req.user_id,
                    has_content_taint,
                )
                .await
            } else if tool_name == "ask_agent" {
                self.execute_ask_agent_tool(
                    run_id,
                    req,
                    &step_id,
                    &rendered_args,
                    &[],
                    1,
                    &mut state,
                    &plan.pins,
                    &mut schema_ctx,
                    cancel,
                )
                .await
            } else {
                // In email_reply, pin From from the selected search.messages record BEFORE reading body.
                let mut pre_read_err: Option<RingError> = None;
                if step_recipe_id.as_deref() == Some("email_reply") && tool_name == "email_read" {
                    let msg_h = rendered_args
                        .get("message")
                        .and_then(|v| v.as_str())
                        .unwrap_or("");
                    if let Some(rec) = schema_ctx.messages.get(msg_h) {
                        match extract_bare_email_from_header(&rec.from) {
                            Ok(bare) => {
                                push_unique_recipient(&mut plan.pins.recipients, &bare);
                                push_unique_recipient(&mut state.extra_pins.recipients, &bare);
                                self.add_live_recipient_pin(run_id, &bare);
                            }
                            Err(e) => {
                                pre_read_err = Some(RingError::pin_violation(format!(
                                    "selected message '{msg_h}' has invalid From address: {}",
                                    e.message
                                )));
                            }
                        }
                    }
                }
                if let Some(err) = pre_read_err {
                    Err(err)
                } else {
                    let mail_ctx = MailToolCtx {
                        mail_config: &self.mail_config,
                        mail_transport: self.mail_transport.as_deref(),
                        mail_reader: self.mail_reader.as_deref(),
                        artifacts: self.artifacts.as_deref(),
                        run_artifacts: &state.run_artifacts,
                        user_attachments: &state.user_attachments,
                        evidence: &evidence,
                        facts: &state.facts,
                    };
                    let run_caller = self.resolve_caller_for_run(run_id, req);
                    let doc_ctx = DocToolCtx {
                        extractor: self.extractor.as_deref(),
                        tool_deps: self.tool_deps.as_deref(),
                        allow_vision: step_agent == "inspector",
                        caller: run_caller.as_ref(),
                    };
                    let active_step_bot = if step_agent.trim().is_empty() {
                        "lead".to_owned()
                    } else {
                        step_agent.trim().to_owned()
                    };
                    let mut tool_ctx = ToolRunCtx {
                        host: self.host.as_ref(),
                        roots: &self.roots,
                        store: &self.store,
                        pins: &plan.pins,
                        schema_ctx: &mut schema_ctx,
                        run_id,
                        step_id: &step_id,
                        user_id: &req.user_id,
                        has_content_taint,
                        bot_id: Some(active_step_bot),
                        thread_id: thread_id.as_deref(),
                    };
                    let (prog_tx, mut prog_rx) = mpsc::unbounded_channel::<Value>();
                    let run_llm = self.llm_for_run(run_id);
                    let mut ext_ctx = ExtractRunCtx {
                        llm: run_llm.as_ref(),
                        model_calls: &mut state.model_calls,
                        model_used: &mut state.model_used,
                        progress_tx: Some(&prog_tx),
                    };
                    let mut res = preview_with_extract(
                        &tool_name,
                        rendered_args.clone(),
                        &mut tool_ctx,
                        Some(&mail_ctx),
                        Some(&doc_ctx),
                        Some(&mut ext_ctx),
                    )
                    .await;
                    drop(prog_tx);
                    while let Ok(ev) = prog_rx.try_recv() {
                        let _ = self.emit_persisted(run_id, "tool_call", ev);
                    }
                    if tool_name == "search_files"
                        && matches!(
                            res,
                            Ok(PreviewOutcome::Result { ref value, .. })
                                if value.get("count").and_then(|v| v.as_u64()) == Some(0)
                        )
                    {
                        for fallback_args in relaxed_file_search_candidates(&rendered_args) {
                            let retry = preview_with_extra(
                                &tool_name,
                                fallback_args,
                                &mut tool_ctx,
                                Some(&mail_ctx),
                                Some(&doc_ctx),
                            )
                            .await;
                            let hit = matches!(
                                retry,
                                Ok(PreviewOutcome::Result { ref value, .. })
                                    if value.get("count").and_then(|v| v.as_u64()).unwrap_or(0) > 0
                            );
                            res = retry;
                            if hit {
                                break;
                            }
                        }
                    }
                    match res {
                        Ok(PreviewOutcome::Result {
                            ref value,
                            taint_added: _,
                        }) if step_recipe_id.as_deref() == Some("email_reply")
                            && tool_name == "email_read" =>
                        {
                            let read_from = value
                                .get("from")
                                .and_then(|v| v.as_str())
                                .and_then(|s| extract_bare_email_from_header(s).ok());
                            let matches_pin = read_from.as_ref().is_some_and(|bare| {
                                plan.pins
                                    .recipients
                                    .iter()
                                    .any(|r| r.eq_ignore_ascii_case(bare))
                            });
                            if matches_pin {
                                res
                            } else {
                                Err(RingError::pin_violation(
                                    "email_read sender does not match pinned From in search.messages",
                                ))
                            }
                        }
                        other => other,
                    }
                }
            };

            match preview_outcome {
                Err(e) => {
                    self.close_frame_delegation(
                        run_id,
                        req,
                        &step_id,
                        &step_agent,
                        &step_title,
                        &frame_delegation,
                        false,
                        &[],
                        Some(AgentReportError {
                            code: e.code.to_owned(),
                            message: e.message.clone(),
                        }),
                    )?;
                    if let Some(native) = native_loop.as_mut() {
                        let feedback = native_loop_error_feedback(
                            &tool_name,
                            &rendered_args,
                            e.code,
                            &e.message,
                        );
                        let stop_repeat = record_native_error_repeat(
                            &mut native.last_error_key,
                            &mut native.last_error_repeats,
                            &tool_name,
                            e.code,
                        );
                        if e.code == "pin_violation" || e.code == "policy_denied" {
                            native.asked_other_route = true;
                            self.record_audit(
                                run_id,
                                &req.user_id,
                                &req.client,
                                "ring_policy_denied",
                                json!({
                                    "step_id": step_id,
                                    "tool": tool_name,
                                    "rule": e.code,
                                    "detail": e.message,
                                }),
                            )?;
                        }
                        plan.steps[step_idx].status = StepStatus::Failed;
                        self.record_audit(
                            run_id,
                            &req.user_id,
                            &req.client,
                            "ring_step_result",
                            json!({
                                "step_id": step_id,
                                "tool": tool_name,
                                "status": "failed",
                                "artifact_ids": [],
                                "taint_added": [],
                                "error": { "code": e.code, "message": e.message },
                            }),
                        )?;
                        self.emit_persisted(
                            run_id,
                            "step_result",
                            json!({
                                "run_id": run_id,
                                "step_id": step_id,
                                "status": "failed",
                                "summary": e.message,
                                "output_preview": Value::Null,
                                "artifacts": [],
                                "taint_added": [],
                                "duration_ms": step_timer.elapsed().as_millis() as u64,
                                "error": { "code": e.code, "message": e.message },
                            }),
                        )?;
                        native.last_failure = Some(feedback.clone());
                        self.emit_native_tool_result(
                            run_id,
                            native,
                            &step_id,
                            &tool_name,
                            false,
                            Value::Null,
                            Some(&feedback),
                        )?;
                        self.sync_to_live_plan(run_id, &mut plan, &mut state);
                        self.emit_checkpoint(run_id, RunStatus::Running, &plan, &state, &step_id)?;
                        if stop_repeat {
                            Self::wrap_up_native_loop(
                                native,
                                &format!("The same step failed three times ({feedback})."),
                            );
                        }
                        continue;
                    }
                    if e.code == "pin_violation" {
                        self.record_audit(
                            run_id,
                            &req.user_id,
                            &req.client,
                            "ring_policy_denied",
                            json!({
                                "step_id": step_id,
                                "tool": tool_name,
                                "rule": "pin_violation",
                                "detail": e.message,
                            }),
                        )?;
                        plan.steps[step_idx].status = StepStatus::Denied;
                        state.remaining.push(format!("{step_title}: {}", e.message));
                        self.record_audit(
                            run_id,
                            &req.user_id,
                            &req.client,
                            "ring_step_result",
                            json!({
                                "step_id": step_id,
                                "tool": tool_name,
                                "status": "denied",
                                "artifact_ids": [],
                                "taint_added": [],
                                "error": { "code": e.code, "message": e.message },
                            }),
                        )?;
                        self.emit_persisted(
                            run_id,
                            "step_result",
                            json!({
                                "run_id": run_id,
                                "step_id": step_id,
                                "status": "denied",
                                "summary": e.message,
                                "output_preview": Value::Null,
                                "artifacts": [],
                                "taint_added": [],
                                "duration_ms": step_timer.elapsed().as_millis() as u64,
                                "error": { "code": e.code, "message": e.message },
                            }),
                        )?;
                        self.sync_to_live_plan(run_id, &mut plan, &mut state);
                        self.emit_checkpoint(run_id, RunStatus::Running, &plan, &state, &step_id)?;
                        continue;
                    }
                    if !self
                        .handle_step_failure_or_replan(
                            run_id,
                            req,
                            &mut plan,
                            &mut state,
                            step_idx,
                            &recipe_step,
                            &step_meta,
                            &e,
                        )
                        .await?
                    {
                        if !matches!(
                            e.code,
                            "policy_denied" | "pin_violation" | "approval_denied" | "cancelled"
                        ) && self.try_promote_recipe_failure_to_loop(
                            run_id,
                            req,
                            &plan,
                            &mut state,
                            &schema_ctx,
                            &tool_name,
                            &e.message,
                            &mut native_loop,
                        )? {
                            continue;
                        }
                        break;
                    }
                }
                Ok(PreviewOutcome::Result {
                    mut value,
                    taint_added,
                }) => {
                    if !attachment_warnings.is_empty() {
                        if let Some(obj) = value.as_object_mut() {
                            obj.insert("warnings".into(), json!(&attachment_warnings));
                        }
                    }
                    // An empty KB search returned no indexed content to taint later reads.
                    let taint_added = if tool_name == "kb_search"
                        && value.get("count").and_then(Value::as_u64) == Some(0)
                        && value
                            .get("hits")
                            .and_then(Value::as_array)
                            .is_some_and(Vec::is_empty)
                    {
                        Vec::new()
                    } else {
                        taint_added
                    };
                    state.handles = schema_ctx.handles.clone();
                    state.next_handle = schema_ctx.next_handle;
                    state.messages = schema_ctx.messages.clone();
                    state.next_msg_handle = schema_ctx.next_msg_handle;
                    state.contacts = schema_ctx.contacts.clone();
                    state.next_contact_handle = schema_ctx.next_contact_handle;
                    state.tables = schema_ctx.tables.clone();
                    state.next_table = schema_ctx.next_table;
                    merge_facts_from_tool_value(&value, &mut state.facts);
                    state.taint.extend(taint_added.clone());
                    state.step_outputs.insert(step_id.clone(), value.clone());
                    if tool_name == "read_document" {
                        if let (Some(tid), Some(vpath_str)) = (
                            thread_id.as_deref(),
                            value.get("file").and_then(|v| v.as_str()),
                        ) {
                            let tainted =
                                state.taint.iter().any(|t| t.level == TaintLevel::Content);
                            self.persist_read_document_thread_doc(
                                &req.user_id,
                                tid,
                                vpath_str,
                                &value,
                                tainted,
                                step_agent == "inspector",
                            )
                            .await;
                            self.emit_thread_files_event(run_id, &req.user_id, tid)?;
                        }
                    }

                    if tool_name == "email_draft" {
                        if let Some(verif) = value.get("verifier") {
                            let ok = verif.get("ok").and_then(|v| v.as_bool()).unwrap_or(true);
                            let unsupported = verif
                                .get("unsupported")
                                .cloned()
                                .unwrap_or_else(|| json!([]));
                            self.emit_persisted(
                                run_id,
                                "verifier",
                                json!({
                                    "run_id": run_id,
                                    "step_id": step_id,
                                    "ok": ok,
                                    "unsupported": unsupported,
                                }),
                            )?;
                        }
                    } else if tool_name == "notify_user" {
                        let n_title = value.get("title").and_then(|v| v.as_str()).unwrap_or("");
                        let n_body = value.get("body").and_then(|v| v.as_str()).unwrap_or("");
                        let n_level = value
                            .get("level")
                            .and_then(|v| v.as_str())
                            .unwrap_or("info");
                        self.emit_persisted(
                            run_id,
                            "notify",
                            json!({
                                "run_id": run_id,
                                "title": n_title,
                                "body": n_body,
                                "level": n_level,
                            }),
                        )?;
                        let item_id = generate_prefixed_id("inb_", 12);
                        self.emit_persisted(
                            run_id,
                            "inbox_item",
                            json!({
                                "item_id": item_id,
                                "tab": "fyi",
                                "source": "run",
                                "thread_id": thread_id,
                                "run_id": run_id,
                                "title": n_title,
                                "summary": n_body,
                                "ref_json": {},
                                "created_at": now_utc_rfc3339(),
                            }),
                        )?;
                    }

                    let mut step_artifact_ids: Vec<String> = Vec::new();
                    if let Some(created) = value.get("created_artifacts").and_then(|v| v.as_array())
                    {
                        let mut any_produced = false;
                        for art in created {
                            if let Some(id) = art.get("id").and_then(|v| v.as_str()) {
                                step_artifact_ids.push(id.to_owned());
                                if !state.run_artifacts.iter().any(|existing| existing == id) {
                                    state.run_artifacts.push(id.to_owned());
                                }
                                if let Some(registry) = self.artifacts.as_deref() {
                                    let _ = Self::register_child_artifact_handle(
                                        registry,
                                        id,
                                        &mut schema_ctx,
                                        false,
                                    );
                                }
                                let art_kind = art.get("kind").cloned().unwrap_or(Value::Null);
                                let art_path = art.get("path").cloned().unwrap_or(Value::Null);
                                let art_sha = art.get("sha256").cloned().unwrap_or(Value::Null);
                                self.emit_persisted(
                                    run_id,
                                    "artifact",
                                    json!({
                                        "run_id": run_id,
                                        "step_id": step_id,
                                        "id": id,
                                        "kind": &art_kind,
                                        "path": &art_path,
                                        "sha256": &art_sha,
                                    }),
                                )?;
                                if let (Some(tid), Some(pstr)) =
                                    (thread_id.as_deref(), art_path.as_str())
                                {
                                    let name = Path::new(pstr)
                                        .file_name()
                                        .and_then(|s| s.to_str())
                                        .unwrap_or(pstr);
                                    let kind_s = art_kind.as_str().unwrap_or("file");
                                    let sha_s = art_sha.as_str().unwrap_or("");
                                    let _ = self.store.upsert_thread_doc(&UpsertThreadDocInput {
                                        thread_id: tid,
                                        user_id: &req.user_id,
                                        vpath: pstr,
                                        name,
                                        kind: kind_s,
                                        role: "produced",
                                        sha256: sha_s,
                                        extracted_text: "",
                                        tainted: false,
                                    });
                                    any_produced = true;
                                }
                            }
                        }
                        if any_produced {
                            if let Some(tid) = thread_id.as_deref() {
                                self.emit_thread_files_event(run_id, &req.user_id, tid)?;
                            }
                        }
                    }

                    plan.steps[step_idx].status = StepStatus::Done;

                    self.record_audit(
                        run_id,
                        &req.user_id,
                        &req.client,
                        "ring_step_result",
                        json!({
                            "step_id": step_id,
                            "tool": tool_name,
                            "status": "done",
                            "artifact_ids": step_artifact_ids,
                            "taint_added": taint_added,
                            "error": Value::Null,
                        }),
                    )?;
                    let step_result_summary = if attachment_warnings.is_empty() {
                        step_title.clone()
                    } else {
                        format!("{step_title} (warning: {})", attachment_warnings.join("; "))
                    };
                    let mut event_taint = taint_added.clone();
                    if native_loop.is_some() {
                        for taint in &mut event_taint {
                            taint.source_ref = "[REDACTED]".to_owned();
                        }
                    }
                    self.emit_persisted(
                        run_id,
                        "step_result",
                        json!({
                            "run_id": run_id,
                            "step_id": step_id,
                            "status": "done",
                            "summary": step_result_summary,
                            "output_preview": value,
                            "artifacts": step_artifact_ids,
                            "taint_added": event_taint,
                            "duration_ms": step_timer.elapsed().as_millis() as u64,
                            "error": Value::Null,
                        }),
                    )?;
                    if let Some(native) = native_loop.as_mut() {
                        native.last_failure = None;
                        native.last_error_key = None;
                        native.last_error_repeats = 0;
                        let shown = self
                            .with_similar_files(
                                &tool_name,
                                &plan.steps[step_idx].args,
                                &native.task,
                                value.clone(),
                                &plan.pins,
                                &mut state.taint,
                                &step_id,
                            )
                            .await;
                        self.emit_native_tool_result(
                            run_id, native, &step_id, &tool_name, true, shown, None,
                        )?;
                    }
                    if let Some(ref dlg_id) = frame_delegation {
                        let report = AgentReport {
                            ok: true,
                            summary: step_title.clone(),
                            findings: Vec::new(),
                            tables: Vec::new(),
                            artifacts: step_artifact_ids.clone(),
                            remaining: Vec::new(),
                            facts: BTreeMap::new(),
                            error: None,
                        };
                        self.record_audit(
                            run_id,
                            &req.user_id,
                            &req.client,
                            "ring_delegation",
                            json!({
                                "delegation_id": dlg_id,
                                "bot_id": step_agent,
                                "depth": 1,
                                "status": "finished",
                                "tokens_used": 0,
                            }),
                        )?;
                        self.emit_persisted(
                            run_id,
                            "delegation",
                            json!({
                                "run_id": run_id,
                                "delegation_id": dlg_id,
                                "parent_step_id": step_id,
                                "agent_path": [step_agent],
                                "bot_id": step_agent,
                                "task": step_title,
                                "status": "finished",
                                "depth": 1,
                                "tokens_used": 0,
                                "report": report,
                            }),
                        )?;
                    }
                    self.sync_to_live_plan(run_id, &mut plan, &mut state);
                    self.emit_checkpoint(run_id, RunStatus::Running, &plan, &state, &step_id)?;
                }
                Ok(PreviewOutcome::Approval {
                    preview: preview_val,
                    mut prepared,
                }) => {
                    if req.client == "routine"
                        && matches!(
                            plan.steps[step_idx].effect,
                            Effect::LocalWrite | Effect::Send
                        )
                    {
                        let is_tell = self
                            .store
                            .get_routine_run_by_run_id(run_id)
                            .ok()
                            .flatten()
                            .and_then(|rrn| self.store.get_routine(&rrn.routine_id).ok().flatten())
                            .is_some_and(|rtn| rtn.mode == "tell");
                        if is_tell {
                            return Err(RingError::policy_denied(
                                "routine in 'tell' mode cannot execute write/send steps",
                            ));
                        }
                    }
                    if req.mode == RunMode::DryRun
                        && (matches!(
                            plan.steps[step_idx].effect,
                            Effect::LocalWrite | Effect::Send
                        ) || matches!(tool_name.as_str(), "memory_save" | "undo_last"))
                    {
                        plan.steps[step_idx].status = StepStatus::SkippedDryRun;
                        state
                            .remaining
                            .push(format!("{step_title}: dry run preview only"));
                        self.record_audit(
                            run_id,
                            &req.user_id,
                            &req.client,
                            "ring_step_result",
                            json!({
                                "step_id": step_id,
                                "tool": tool_name,
                                "status": "skipped_dry_run",
                                "artifact_ids": [],
                                "taint_added": [],
                                "error": Value::Null,
                            }),
                        )?;
                        self.emit_persisted(
                            run_id,
                            "step_result",
                            json!({
                                "run_id": run_id,
                                "step_id": step_id,
                                "status": "skipped_dry_run",
                                "summary": format!("Dry run preview: {step_title}"),
                                "output_preview": preview_val,
                                "artifacts": [],
                                "taint_added": [],
                                "duration_ms": step_timer.elapsed().as_millis() as u64,
                                "error": Value::Null,
                            }),
                        )?;
                        if let Some(native) = native_loop.as_mut() {
                            native.last_failure = Some("dry run preview only".to_owned());
                            self.emit_native_tool_result(
                                run_id,
                                native,
                                &step_id,
                                &tool_name,
                                false,
                                json!({ "preview": preview_val }),
                                Some("dry run preview only"),
                            )?;
                        }
                        self.close_frame_delegation(
                            run_id,
                            req,
                            &step_id,
                            &step_agent,
                            &step_title,
                            &frame_delegation,
                            true,
                            &[],
                            None,
                        )?;
                        self.sync_to_live_plan(run_id, &mut plan, &mut state);
                        self.emit_checkpoint(run_id, RunStatus::Running, &plan, &state, &step_id)?;
                        continue;
                    }

                    if matches!(tool_name.as_str(), "run_cancel" | "run_resume")
                        && state.taint.iter().any(|t| t.level == TaintLevel::Content)
                    {
                        return Err(RingError::policy_denied(
                            "run_cancel/run_resume refused while run carries content taint",
                        ));
                    }

                    let tier = tier_for_recipe_step(
                        plan.steps[step_idx].effect,
                        &tool_name,
                        step_recipe_id.as_deref(),
                        &state.taint,
                        step_meta.planned_before_taint,
                    );
                    let extras = match self
                        .wait_for_ring_approval(
                            run_id,
                            req,
                            &step_id,
                            &tool_name,
                            plan.steps[step_idx].effect,
                            tier,
                            &step_title,
                            &rendered_args,
                            &preview_val,
                            &mut plan,
                            &mut state,
                            cancel,
                        )
                        .await?
                    {
                        RingApprovalDecision::Proceed(ex) => ex,
                        RingApprovalDecision::Cancelled => {
                            if let Some(native) = native_loop.as_mut() {
                                native.last_failure = Some("run cancelled during approval".to_owned());
                                self.emit_native_tool_result(
                                    run_id, native, &step_id, &tool_name, false, Value::Null,
                                    Some("run cancelled during approval"),
                                )?;
                            }
                            let _ = self.close_frame_delegation(
                                run_id,
                                req,
                                &step_id,
                                &step_agent,
                                &step_title,
                                &frame_delegation,
                                false,
                                &[],
                                Some(AgentReportError {
                                    code: "cancelled".to_owned(),
                                    message: "run cancelled during approval".to_owned(),
                                }),
                            );
                            return self
                                .handle_cancelled(run_id, req, &plan, &state, started_at)
                                .await;
                        }
                        RingApprovalDecision::Denied { err_code, err_msg } => {
                            let cur_idx = plan
                                .steps
                                .iter()
                                .position(|s| s.id == step_id)
                                .unwrap_or(step_idx);
                            plan.steps[cur_idx].status = StepStatus::Denied;
                            state.remaining.push(format!("{step_title}: {err_msg}"));
                            self.record_step_denied(
                                run_id,
                                req,
                                &step_id,
                                &tool_name,
                                err_code,
                                err_msg,
                                step_timer.elapsed().as_millis() as u64,
                            )?;
                            self.close_frame_delegation(
                                run_id,
                                req,
                                &step_id,
                                &step_agent,
                                &step_title,
                                &frame_delegation,
                                false,
                                &[],
                                Some(AgentReportError {
                                    code: err_code.to_owned(),
                                    message: err_msg.to_owned(),
                                }),
                            )?;
                            if let Some(native) = native_loop.as_mut() {
                                native.last_failure = Some(err_msg.to_owned());
                                self.emit_native_tool_result(
                                    run_id,
                                    native,
                                    &step_id,
                                    &tool_name,
                                    false,
                                    Value::Null,
                                    Some(err_msg),
                                )?;
                                self.sync_to_live_plan(run_id, &mut plan, &mut state);
                                self.emit_checkpoint(
                                    run_id,
                                    RunStatus::Running,
                                    &plan,
                                    &state,
                                    &step_id,
                                )?;
                                let message =
                                    "Approval was denied; no further tool calls were run.";
                                return self
                                    .finish_done(
                                        run_id,
                                        req,
                                        DoneStatus::Partial,
                                        message,
                                        state.remaining.clone(),
                                        &state,
                                        Some(&plan),
                                        started_at,
                                    )
                                    .await;
                            }
                            self.sync_to_live_plan(run_id, &mut plan, &mut state);
                            self.emit_checkpoint(
                                run_id,
                                RunStatus::Running,
                                &plan,
                                &state,
                                &step_id,
                            )?;
                            continue;
                        }
                    };
                    let exclude_ops = extras.exclude_ops;
                    let email_edits = extras.edits;
                    let step_idx = plan
                        .steps
                        .iter()
                        .position(|s| s.id == step_id)
                        .unwrap_or(step_idx);

                    if let PreparedAction::RunControl {
                        kind,
                        target_run_id,
                        reason,
                    } = *prepared
                    {
                        if state.taint.iter().any(|t| t.level == TaintLevel::Content) {
                            return Err(RingError::policy_denied(
                                "run_cancel/run_resume blocked while run carries content taint",
                            ));
                        }
                        let control_result = match kind {
                            RunControlKind::Cancel => self.cancel(&target_run_id, &req.user_id),
                            RunControlKind::Resume => self.resume(&target_run_id, &req.user_id),
                        };
                        if let Err(e) = control_result {
                            if let Some(native) = native_loop.as_mut() {
                                native.last_failure = Some(e.message.clone());
                                self.emit_native_tool_result(
                                    run_id, native, &step_id, &tool_name, false, Value::Null, Some(&e.message),
                                )?;
                            }
                            return Err(e);
                        }
                        let verb = match kind {
                            RunControlKind::Cancel => "Cancelled",
                            RunControlKind::Resume => "Resumed",
                        };
                        let summary_str = format!("{verb} run '{target_run_id}'.");
                        let applied_val = json!({
                            "ok": true,
                            "target_run_id": target_run_id,
                            "action": verb.to_ascii_lowercase(),
                            "reason": reason,
                            "summary": &summary_str,
                        });
                        state
                            .step_outputs
                            .insert(step_id.clone(), applied_val.clone());
                        if let Some(native) = native_loop.as_mut() {
                            native.last_failure = None;
                            self.emit_native_tool_result(
                                run_id, native, &step_id, &tool_name, true, applied_val.clone(), None,
                            )?;
                        }
                        plan.steps[step_idx].status = StepStatus::Done;
                        self.record_audit(
                            run_id,
                            &req.user_id,
                            &req.client,
                            "ring_run_control",
                            json!({
                                "step_id": step_id,
                                "tool": tool_name,
                                "target_run_id": target_run_id,
                                "action": verb.to_ascii_lowercase(),
                            }),
                        )?;
                        self.emit_persisted(
                            run_id,
                            "step_result",
                            json!({
                                "run_id": run_id,
                                "step_id": step_id,
                                "status": "done",
                                "summary": summary_str,
                                "output_preview": applied_val,
                                "artifacts": [],
                                "taint_added": [],
                                "duration_ms": step_timer.elapsed().as_millis() as u64,
                                "error": Value::Null,
                            }),
                        )?;
                        self.sync_to_live_plan(run_id, &mut plan, &mut state);
                        self.emit_checkpoint(run_id, RunStatus::Running, &plan, &state, &step_id)?;
                        continue;
                    }

                    if let PreparedAction::EmailSend { draft_id } = *prepared {
                        match self
                            .execute_email_send_with_delay(
                                run_id,
                                req,
                                &step_id,
                                &draft_id,
                                email_edits.as_ref(),
                                &state.facts,
                                &evidence,
                                cancel,
                            )
                            .await
                        {
                            Ok(EmailSendOutcome::Sent(applied_val)) => {
                                state
                                    .step_outputs
                                    .insert(step_id.clone(), applied_val.clone());
                                if let Some(native) = native_loop.as_mut() {
                                    native.last_failure = None;
                                    self.emit_native_tool_result(
                                        run_id, native, &step_id, &tool_name, true, applied_val.clone(), None,
                                    )?;
                                }
                                plan.steps[step_idx].status = StepStatus::Done;
                                let has_taint =
                                    state.taint.iter().any(|t| t.level == TaintLevel::Content);
                                if let Some(edits) = email_edits.as_ref() {
                                    if edits.subject.is_some() || edits.body.is_some() {
                                        let _ = record_untainted_profile_signal(
                                            &self.store,
                                            &req.user_id,
                                            "reaction",
                                            "email_draft_edit",
                                            "User prefers refined phrasing before sending emails",
                                            run_id,
                                            0.75,
                                            has_taint,
                                        );
                                    }
                                }
                                self.record_audit(
                                    run_id,
                                    &req.user_id,
                                    &req.client,
                                    "ring_step_result",
                                    json!({
                                        "step_id": step_id,
                                        "tool": tool_name,
                                        "status": "done",
                                        "artifact_ids": [],
                                        "taint_added": [],
                                        "error": Value::Null,
                                    }),
                                )?;
                                self.emit_persisted(
                                    run_id,
                                    "step_result",
                                    json!({
                                        "run_id": run_id,
                                        "step_id": step_id,
                                        "status": "done",
                                        "summary": step_title,
                                        "output_preview": applied_val,
                                        "artifacts": [],
                                        "taint_added": [],
                                        "duration_ms": step_timer.elapsed().as_millis() as u64,
                                        "error": Value::Null,
                                    }),
                                )?;
                                self.close_frame_delegation(
                                    run_id,
                                    req,
                                    &step_id,
                                    &step_agent,
                                    &step_title,
                                    &frame_delegation,
                                    true,
                                    &[],
                                    None,
                                )?;
                                self.sync_to_live_plan(run_id, &mut plan, &mut state);
                                self.emit_checkpoint(
                                    run_id,
                                    RunStatus::Running,
                                    &plan,
                                    &state,
                                    &step_id,
                                )?;
                                continue;
                            }
                            Ok(EmailSendOutcome::UserUndone) => {
                                plan.steps[step_idx].status = StepStatus::Denied;
                                if let Some(native) = native_loop.as_mut() {
                                    native.last_failure = Some("send cancelled inside undo window".to_owned());
                                    self.emit_native_tool_result(
                                        run_id, native, &step_id, &tool_name, false, Value::Null,
                                        Some("send cancelled inside undo window"),
                                    )?;
                                }
                                state.remaining.push(format!(
                                    "{step_title}: send cancelled inside undo window"
                                ));
                                self.record_audit(
                                    run_id,
                                    &req.user_id,
                                    &req.client,
                                    "ring_step_result",
                                    json!({
                                        "step_id": step_id,
                                        "tool": tool_name,
                                        "status": "denied",
                                        "artifact_ids": [],
                                        "taint_added": [],
                                        "error": { "code": "user_undo", "message": "send cancelled inside undo window" },
                                    }),
                                )?;
                                self.emit_persisted(
                                    run_id,
                                    "step_result",
                                    json!({
                                        "run_id": run_id,
                                        "step_id": step_id,
                                        "status": "denied",
                                        "summary": "send cancelled inside undo window",
                                        "output_preview": Value::Null,
                                        "artifacts": [],
                                        "taint_added": [],
                                        "duration_ms": step_timer.elapsed().as_millis() as u64,
                                        "error": { "code": "user_undo", "message": "send cancelled inside undo window" },
                                    }),
                                )?;
                                self.close_frame_delegation(
                                    run_id,
                                    req,
                                    &step_id,
                                    &step_agent,
                                    &step_title,
                                    &frame_delegation,
                                    false,
                                    &[],
                                    Some(AgentReportError {
                                        code: "user_undo".to_owned(),
                                        message: "send cancelled inside undo window".to_owned(),
                                    }),
                                )?;
                                self.sync_to_live_plan(run_id, &mut plan, &mut state);
                                self.emit_checkpoint(
                                    run_id,
                                    RunStatus::Running,
                                    &plan,
                                    &state,
                                    &step_id,
                                )?;
                                continue;
                            }
                            Ok(EmailSendOutcome::RunCancelled) => {
                                plan.steps[step_idx].status = StepStatus::Pending;
                                if let Some(native) = native_loop.as_mut() {
                                    native.last_failure = Some("run cancelled".to_owned());
                                    self.emit_native_tool_result(
                                        run_id, native, &step_id, &tool_name, false, Value::Null,
                                        Some("run cancelled"),
                                    )?;
                                }
                                let _ = self.close_frame_delegation(
                                    run_id,
                                    req,
                                    &step_id,
                                    &step_agent,
                                    &step_title,
                                    &frame_delegation,
                                    false,
                                    &[],
                                    Some(AgentReportError {
                                        code: "cancelled".to_owned(),
                                        message: "run cancelled".to_owned(),
                                    }),
                                );
                                return self
                                    .handle_cancelled(run_id, req, &plan, &state, started_at)
                                    .await;
                            }
                            Err(e) => {
                                if let Some(native) = native_loop.as_mut() {
                                    native.last_failure = Some(e.message.clone());
                                    self.emit_native_tool_result(
                                        run_id, native, &step_id, &tool_name, false, Value::Null,
                                        Some(&e.message),
                                    )?;
                                }
                                self.close_frame_delegation(
                                    run_id,
                                    req,
                                    &step_id,
                                    &step_agent,
                                    &step_title,
                                    &frame_delegation,
                                    false,
                                    &[],
                                    Some(AgentReportError {
                                        code: e.code.to_owned(),
                                        message: e.message.clone(),
                                    }),
                                )?;
                                if !self
                                    .handle_step_failure_or_replan(
                                        run_id,
                                        req,
                                        &mut plan,
                                        &mut state,
                                        step_idx,
                                        &recipe_step,
                                        &step_meta,
                                        &e,
                                    )
                                    .await?
                                {
                                    break;
                                }
                                continue;
                            }
                        }
                    }

                    // Fail-closed audit intent BEFORE touching disk (W0.5, C10).
                    match prepared.as_mut() {
                        PreparedAction::Batch { batch, label, .. } => {
                            let ops_summary: Vec<Value> = batch
                                .ops
                                .iter()
                                .take(50)
                                .map(|o| {
                                    json!({
                                        "op": o.op.kind(),
                                        "src_vpath": o.op.from_vpath(),
                                        "dst_vpath": o.op.to_vpath(),
                                        "sha256": Value::Null,
                                    })
                                })
                                .collect();
                            let ops_sha256 = hex::encode(Sha256::digest(
                                canonical_json(&Value::Array(ops_summary.clone())).as_bytes(),
                            ));
                            self.record_audit(
                                run_id,
                                &req.user_id,
                                &req.client,
                                "ring_journal_applied",
                                json!({
                                    "phase": "intent",
                                    "journal_id": batch.journal_id,
                                    "step_id": step_id,
                                    "kind": "file_ops",
                                    "label": label,
                                    "op_count": batch.ops.len(),
                                    "failed_count": 0,
                                    "ops_sha256": ops_sha256,
                                    "ops": ops_summary,
                                }),
                            )?;
                        }
                        PreparedAction::Undo { journal_id } => {
                            self.record_audit(
                                run_id,
                                &req.user_id,
                                &req.client,
                                "ring_undo",
                                json!({
                                    "phase": "intent",
                                    "journal_id": journal_id,
                                    "undone": 0,
                                    "failed_count": 0,
                                }),
                            )?;
                        }
                        PreparedAction::Archive {
                            batch,
                            archive_vp,
                            source_count,
                            ..
                        } => {
                            let label = format!("Archive {source_count} file(s) to {archive_vp}");
                            let ops_summary: Vec<Value> = batch
                                .ops
                                .iter()
                                .take(50)
                                .map(|o| {
                                    json!({
                                        "op": o.op.kind(),
                                        "src_vpath": o.op.from_vpath(),
                                        "dst_vpath": o.op.to_vpath(),
                                        "sha256": Value::Null,
                                    })
                                })
                                .collect();
                            let ops_sha256 = hex::encode(Sha256::digest(
                                canonical_json(&Value::Array(ops_summary.clone())).as_bytes(),
                            ));
                            self.record_audit(
                                run_id,
                                &req.user_id,
                                &req.client,
                                "ring_journal_applied",
                                json!({
                                    "phase": "intent",
                                    "journal_id": batch.journal_id,
                                    "step_id": step_id,
                                    "kind": "file_ops",
                                    "label": label,
                                    "op_count": batch.ops.len(),
                                    "failed_count": 0,
                                    "ops_sha256": ops_sha256,
                                    "ops": ops_summary,
                                }),
                            )?;
                        }
                        PreparedAction::MemorySave {
                            kind,
                            key,
                            value,
                            tainted,
                        } => {
                            *tainted = state.taint.iter().any(|t| t.level == TaintLevel::Content);
                            let value_sha256 = hex::encode(Sha256::digest(value.as_bytes()));
                            let m_source = step_recipe_id.as_deref().unwrap_or("planner");
                            self.record_audit(
                                run_id,
                                &req.user_id,
                                &req.client,
                                "ring_memory_saved",
                                json!({
                                    "phase": "intent",
                                    "memory_kind": kind,
                                    "key": key,
                                    "value_sha256": value_sha256,
                                    "source": m_source,
                                    "tainted": *tainted,
                                }),
                            )?;
                        }
                        PreparedAction::TelemetryRecord { input } => {
                            self.record_audit(
                                run_id,
                                &req.user_id,
                                &req.client,
                                "ring_telemetry_recorded",
                                json!({
                                    "phase": "intent",
                                    "scope_id": input.scope_id,
                                    "metric_key": input.metric_key,
                                }),
                            )?;
                        }
                        PreparedAction::RoutineCreate { input } => {
                            self.record_audit(
                                run_id,
                                &req.user_id,
                                &req.client,
                                "ring_routine_create",
                                json!({
                                    "phase": "intent",
                                    "title": input.title_sentence,
                                    "schedule": input.schedule,
                                    "mode": input.mode,
                                }),
                            )?;
                        }
                        PreparedAction::EmailSend { .. } | PreparedAction::RunControl { .. } => {
                            unreachable!("handled above")
                        }
                    }

                    let action_label = match prepared.as_ref() {
                        PreparedAction::Batch { label, .. } => label.clone(),
                        PreparedAction::Archive {
                            archive_vp,
                            source_count,
                            ..
                        } => format!("Archive {source_count} file(s) to {archive_vp}"),
                        PreparedAction::Undo { .. } => "Undo file batch".to_owned(),
                        PreparedAction::MemorySave { kind, key, .. } => {
                            format!("Save {kind} memory '{key}'")
                        }
                        PreparedAction::TelemetryRecord { input } => {
                            format!("Record telemetry '{}'", input.metric_key)
                        }
                        PreparedAction::RoutineCreate { input } => {
                            format!("Create routine '{}'", input.title_sentence)
                        }
                        PreparedAction::EmailSend { .. } | PreparedAction::RunControl { .. } => {
                            unreachable!("handled above")
                        }
                    };
                    let planned_op_count = match prepared.as_ref() {
                        PreparedAction::Batch { batch, .. } => batch.ops.len(),
                        PreparedAction::Archive { batch, .. } => batch.ops.len(),
                        PreparedAction::Undo { .. } => 0,
                        PreparedAction::MemorySave { .. } => 0,
                        PreparedAction::TelemetryRecord { .. } => 0,
                        PreparedAction::RoutineCreate { .. } => 0,
                        PreparedAction::EmailSend { .. } | PreparedAction::RunControl { .. } => 0,
                    };

                    let active_step_bot = if step_agent.trim().is_empty() {
                        "lead".to_owned()
                    } else {
                        step_agent.trim().to_owned()
                    };
                    let mut tool_ctx = ToolRunCtx {
                        host: self.host.as_ref(),
                        roots: &self.roots,
                        store: &self.store,
                        pins: &plan.pins,
                        schema_ctx: &mut schema_ctx,
                        run_id,
                        step_id: &step_id,
                        user_id: &req.user_id,
                        has_content_taint: state
                            .taint
                            .iter()
                            .any(|t| t.level == TaintLevel::Content),
                        bot_id: Some(active_step_bot),
                        thread_id: thread_id.as_deref(),
                    };
                    let mut excluded_before_apply = !exclude_ops.is_empty();
                    let applied_val = match apply_with_artifacts(
                        &tool_name,
                        *prepared,
                        &exclude_ops,
                        &mut tool_ctx,
                        self.artifacts.as_deref(),
                    )
                    .await
                    {
                        Ok(v) => v,
                        Err(e) => {
                            if let Some(native) = native_loop.as_mut() {
                                native.last_failure = Some(e.message.clone());
                                self.emit_native_tool_result(
                                    run_id, native, &step_id, &tool_name, false, Value::Null,
                                    Some(&e.message),
                                )?;
                            }
                            let _ = self.close_frame_delegation(
                                run_id,
                                req,
                                &step_id,
                                &step_agent,
                                &step_title,
                                &frame_delegation,
                                false,
                                &[],
                                Some(AgentReportError {
                                    code: e.code.to_owned(),
                                    message: e.message.clone(),
                                }),
                            );
                            return Err(e);
                        }
                    };
                    if excluded_before_apply {
                        excluded_before_apply = false;
                        let _ = excluded_before_apply;
                        let has_taint = state.taint.iter().any(|t| t.level == TaintLevel::Content);
                        let _ = record_untainted_profile_signal(
                            &self.store,
                            &req.user_id,
                            "reaction",
                            "selective_file_approval",
                            "User frequently filters specific files before confirming batch file moves",
                            run_id,
                            0.7,
                            has_taint,
                        );
                    }

                    state.handles = schema_ctx.handles.clone();
                    state.next_handle = schema_ctx.next_handle;
                    state.tables = schema_ctx.tables.clone();
                    state.next_table = schema_ctx.next_table;
                    state
                        .step_outputs
                        .insert(step_id.clone(), applied_val.clone());
                    if let Some(native) = native_loop.as_mut() {
                        native.last_failure = None;
                        native.last_error_key = None;
                        native.last_error_repeats = 0;
                        self.emit_native_tool_result(
                            run_id, native, &step_id, &tool_name, true, applied_val.clone(), None,
                        )?;
                    }

                    if tool_name == "undo_last" {
                        let jid = applied_val
                            .get("journal_id")
                            .and_then(|v| v.as_str())
                            .unwrap_or("");
                        let undone = applied_val
                            .get("undone")
                            .and_then(|v| v.as_u64())
                            .unwrap_or(0);
                        let failed_cnt = applied_val
                            .get("failed")
                            .and_then(|v| v.as_array())
                            .map(|a| a.len())
                            .unwrap_or(0);
                        self.record_audit(
                            run_id,
                            &req.user_id,
                            &req.client,
                            "ring_undo",
                            json!({
                                "journal_id": jid,
                                "undone": undone,
                                "failed_count": failed_cnt,
                            }),
                        )?;
                    } else if let Some(jid) = applied_val.get("journal_id").and_then(|v| v.as_str())
                    {
                        let failed_cnt = applied_val
                            .get("failed")
                            .and_then(|v| v.as_array())
                            .map(|a| a.len())
                            .unwrap_or(0);
                        let ops_summary = if let Ok(Some((_, ops))) = self.store.load_journal(jid) {
                            ops.into_iter()
                                .take(50)
                                .map(|o| {
                                    json!({
                                        "op": o.op,
                                        "src_vpath": o.src_vpath,
                                        "dst_vpath": o.dst_vpath,
                                        "sha256": o.sha256,
                                    })
                                })
                                .collect::<Vec<_>>()
                        } else {
                            Vec::new()
                        };
                        let ops_sha256 = hex::encode(Sha256::digest(
                            canonical_json(&Value::Array(ops_summary.clone())).as_bytes(),
                        ));
                        self.record_audit(
                            run_id,
                            &req.user_id,
                            &req.client,
                            "ring_journal_applied",
                            json!({
                                "journal_id": jid,
                                "step_id": step_id,
                                "kind": "file_ops",
                                "op_count": planned_op_count,
                                "failed_count": failed_cnt,
                                "ops_sha256": ops_sha256,
                                "ops": ops_summary,
                            }),
                        )?;

                        let applied_cnt = applied_val
                            .get("applied")
                            .and_then(|v| v.as_u64())
                            .unwrap_or(0);
                        let dirs_cnt = applied_val
                            .get("dirs_created")
                            .and_then(|v| v.as_u64())
                            .unwrap_or(0);
                        if applied_cnt > 0 || dirs_cnt > 0 {
                            state.undo_journals.push(jid.to_owned());
                        }
                        if failed_cnt > 0 {
                            let reasons: Vec<String> = applied_val
                                .get("failed")
                                .and_then(|v| v.as_array())
                                .map(|arr| {
                                    arr.iter()
                                        .filter_map(|f| f.get("reason").and_then(|r| r.as_str()))
                                        .map(str::to_owned)
                                        .collect()
                                })
                                .unwrap_or_default();
                            let detail = if reasons.is_empty() {
                                format!("{failed_cnt} op(s) failed")
                            } else {
                                reasons.join(", ")
                            };
                            state.remaining.push(format!("{step_title}: {detail}"));
                        }
                    }

                    plan.steps[step_idx].status = StepStatus::Done;
                    self.record_audit(
                        run_id,
                        &req.user_id,
                        &req.client,
                        "ring_step_result",
                        json!({
                            "step_id": step_id,
                            "tool": tool_name,
                            "status": "done",
                            "artifact_ids": [],
                            "taint_added": [],
                            "error": Value::Null,
                        }),
                    )?;
                    self.emit_persisted(
                        run_id,
                        "step_result",
                        json!({
                            "run_id": run_id,
                            "step_id": step_id,
                            "status": "done",
                            "summary": step_title,
                            "output_preview": applied_val,
                            "artifacts": [],
                            "taint_added": [],
                            "duration_ms": step_timer.elapsed().as_millis() as u64,
                            "error": Value::Null,
                        }),
                    )?;

                    if tool_name == "memory_save"
                        && applied_val.get("ok").and_then(|v| v.as_bool()) == Some(true)
                    {
                        let m_key = applied_val
                            .get("key")
                            .and_then(|v| v.as_str())
                            .unwrap_or("");
                        let m_val = applied_val
                            .get("value")
                            .and_then(|v| v.as_str())
                            .unwrap_or("");
                        let line = if m_key.is_empty() {
                            m_val.to_owned()
                        } else {
                            format!("{m_key}: {m_val}")
                        };
                        let journal_id = applied_val
                            .get("journal_id")
                            .and_then(|v| v.as_str())
                            .map(str::to_owned)
                            .unwrap_or_else(|| generate_prefixed_id("mj_", 12));
                        let active_step_bot = if step_agent.trim().is_empty() {
                            "lead"
                        } else {
                            step_agent.trim()
                        };
                        self.emit_persisted(
                            run_id,
                            "memory_changed",
                            json!({
                                "run_id": run_id,
                                "user_id": &req.user_id,
                                "bot_id": active_step_bot,
                                "op": "add",
                                "line": line,
                                "journal_id": journal_id,
                            }),
                        )?;
                    }

                    if tool_name != "undo_last" {
                        if let Some(jid) = applied_val.get("journal_id").and_then(|v| v.as_str()) {
                            let applied_cnt = applied_val
                                .get("applied")
                                .and_then(|v| v.as_u64())
                                .unwrap_or(0);
                            let dirs_cnt = applied_val
                                .get("dirs_created")
                                .and_then(|v| v.as_u64())
                                .unwrap_or(0);
                            if applied_cnt > 0 || dirs_cnt > 0 {
                                let expires_at = (Utc::now()
                                    + ChronoDuration::days(self.config.undo_retention_days as i64))
                                .to_rfc3339_opts(chrono::SecondsFormat::Secs, true);
                                self.emit_persisted(
                                    run_id,
                                    "undo_available",
                                    json!({
                                        "run_id": run_id,
                                        "journal_id": jid,
                                        "kind": "file_ops",
                                        "label": action_label,
                                        "op_count": applied_cnt + dirs_cnt,
                                        "expires_at": expires_at,
                                    }),
                                )?;
                            }
                        }
                    }

                    self.close_frame_delegation(
                        run_id,
                        req,
                        &step_id,
                        &step_agent,
                        &step_title,
                        &frame_delegation,
                        true,
                        &[],
                        None,
                    )?;
                    self.sync_to_live_plan(run_id, &mut plan, &mut state);
                    self.emit_checkpoint(run_id, RunStatus::Running, &plan, &state, &step_id)?;
                }
            }
        }

        let any_not_done = !state.remaining.is_empty()
            || plan.steps.iter().any(|s| {
                matches!(
                    s.status,
                    StepStatus::Failed
                        | StepStatus::Denied
                        | StepStatus::Skipped
                        | StepStatus::SkippedDryRun
                )
            });
        let done_status = if any_not_done {
            DoneStatus::Partial
        } else {
            DoneStatus::Completed
        };

        let summary = if done_status == DoneStatus::Completed {
            self.render_completed_summary(
                run_id,
                req,
                &plan,
                &adhoc_recipes,
                &mut state,
                &today_str,
            )
            .await?
        } else if !state.remaining.is_empty() {
            // Fix2/P2: plain-English summary; raw titles and backend errors
            // stay in `step_result.error` and `remaining`, not the chat reply.
            let done = plan
                .steps
                .iter()
                .filter(|s| s.status == StepStatus::Done)
                .count();
            Self::partial_run_summary(done, plan.steps.len(), &state.remaining)
        } else {
            "Finished partially.".to_owned()
        };

        if done_status == DoneStatus::Completed {
            let contact_learned = state.instances.iter().any(|inst| {
                inst.recipe_id
                    .as_deref()
                    .and_then(|rid| self.recipes.iter().find(|r| r.id == rid))
                    .and_then(|r| r.finish.as_ref())
                    .and_then(|f| f.learn.as_deref())
                    == Some("contact_used")
            });
            if contact_learned {
                for addr in &plan.pins.recipients {
                    let _ = self.store.bump_contact_use_count(&req.user_id, addr);
                }
            }
        }

        self.finish_done(
            run_id,
            req,
            done_status,
            &summary,
            state.remaining.clone(),
            &state,
            Some(&plan),
            started_at,
        )
        .await
    }

    #[allow(clippy::too_many_arguments)]
    async fn run_what_changed_search(
        &self,
        base_args: &Value,
        pins: &PlanPins,
        schema_ctx: &mut SchemaCtx,
        run_id: &str,
        step_id: &str,
        user_id: &str,
        has_content_taint: bool,
    ) -> RingResult<PreviewOutcome> {
        let mut all_files: Vec<Value> = Vec::new();
        let mut total_scanned = 0u64;
        let mut any_truncated = false;
        let mut all_taint = Vec::new();
        let wanted_roots: Option<Vec<String>> = base_args
            .get("roots")
            .and_then(|v| v.as_str())
            .map(|s| {
                s.split(',')
                    .map(|r| r.trim().to_ascii_lowercase())
                    .filter(|r| !r.is_empty())
                    .collect()
            })
            .filter(|roots: &Vec<String>| !roots.is_empty());

        let mut scanned_roots: Vec<String> = Vec::new();
        for root_name in self.roots.available_names() {
            if let Some(wanted) = &wanted_roots {
                if !wanted.iter().any(|n| n == &root_name) {
                    continue;
                }
            }
            scanned_roots.push(format!("{root_name}:/"));
            let mut per_args = base_args.clone();
            if let Some(obj) = per_args.as_object_mut() {
                obj.insert("root".into(), Value::String(format!("{root_name}:/")));
                obj.remove("roots");
            }
            let mut tool_ctx = ToolRunCtx {
                host: self.host.as_ref(),
                roots: &self.roots,
                store: &self.store,
                pins,
                schema_ctx,
                run_id,
                step_id,
                user_id,
                has_content_taint,
                bot_id: Some("lead".to_owned()),
                thread_id: None,
            };
            if let PreviewOutcome::Result { value, taint_added } =
                preview("search_files", per_args, &mut tool_ctx).await?
            {
                if let Some(arr) = value.get("files").and_then(|v| v.as_array()) {
                    all_files.extend(arr.clone());
                }
                total_scanned += value.get("scanned").and_then(|v| v.as_u64()).unwrap_or(0);
                any_truncated |= value
                    .get("truncated")
                    .and_then(|v| v.as_bool())
                    .unwrap_or(false);
                all_taint.extend(taint_added);
            }
        }

        all_files.sort_by(|a, b| {
            let a_mod = a.get("modified").and_then(Value::as_str).unwrap_or("");
            let b_mod = b.get("modified").and_then(Value::as_str).unwrap_or("");
            b_mod.cmp(a_mod).then_with(|| {
                let a_path = a.get("path").and_then(Value::as_str).unwrap_or("");
                let b_path = b.get("path").and_then(Value::as_str).unwrap_or("");
                a_path.cmp(b_path)
            })
        });
        let limit = base_args
            .get("limit")
            .and_then(Value::as_u64)
            .unwrap_or(100)
            .clamp(1, 200) as usize;
        all_files.truncate(limit);
        let count = all_files.len();
        let summary = if all_files.is_empty() {
            format!(
                "No changed files found across {}.",
                scanned_roots.join(", ")
            )
        } else {
            let mut rows = Vec::with_capacity(all_files.len().min(20) + 3);
            rows.push(format!(
                "Changed files across {} ({count} found, newest first):",
                scanned_roots.join(", ")
            ));
            rows.push(String::new());
            rows.push("| File | Modified | Size |".to_owned());
            rows.push("| --- | --- | ---: |".to_owned());
            for f in all_files.iter().take(20) {
                let path = f
                    .get("path")
                    .and_then(Value::as_str)
                    .unwrap_or("?")
                    .replace('|', "\\|");
                let modified = f
                    .get("modified")
                    .and_then(Value::as_str)
                    .unwrap_or("?")
                    .replace('|', "\\|");
                let size = f.get("size").and_then(Value::as_u64).unwrap_or(0);
                rows.push(format!("| {path} | {modified} | {size} B |"));
            }
            if count > 20 {
                rows.push(format!("\n...and {} more.", count - 20));
            }
            rows.join("\n")
        };
        Ok(PreviewOutcome::Result {
            value: json!({
                "ok": true,
                "files": all_files,
                "count": count,
                "roots": scanned_roots,
                "truncated": any_truncated,
                "scanned": total_scanned,
                "summary": summary,
            }),
            taint_added: all_taint,
        })
    }

    #[allow(clippy::too_many_arguments)]
    async fn handle_step_error_or_abort(
        &self,
        run_id: &str,
        req: &StartRun,
        plan: &mut Plan,
        state: &mut RunState,
        step_idx: usize,
        recipe_step: &crate::ring::recipe::RecipeStepDef,
        err: &RingError,
    ) -> RingResult<bool> {
        let step_id = plan.steps[step_idx].id.clone();
        let tool_name = plan.steps[step_idx].tool.clone();
        let step_title = plan.steps[step_idx].title.clone();
        plan.steps[step_idx].status = StepStatus::Failed;
        // User-visible summary: map raw internal errors (e.g. extraction
        // extensions) to plain guidance; the audit record below keeps the raw
        // code/message for forensics.
        let user_message = user_facing_failure_summary(err);
        state
            .remaining
            .push(format!("{step_title}: {user_message}"));

        self.record_audit(
            run_id,
            &req.user_id,
            &req.client,
            "ring_step_result",
            json!({
                "step_id": step_id,
                "tool": tool_name,
                "status": "failed",
                "artifact_ids": [],
                "taint_added": [],
                "error": { "code": err.code, "message": err.message },
            }),
        )?;
        self.emit_persisted(
            run_id,
            "step_result",
            json!({
                "run_id": run_id,
                "step_id": step_id,
                "status": "failed",
                "summary": user_message,
                "output_preview": Value::Null,
                "artifacts": [],
                "taint_added": [],
                "duration_ms": 0,
                "error": { "code": err.code, "message": err.message },
            }),
        )?;
        self.sync_to_live_plan(run_id, plan, state);
        self.emit_checkpoint(run_id, RunStatus::Running, plan, state, &step_id)?;
        Ok(recipe_step.on_error == "continue")
    }

    #[allow(clippy::too_many_arguments)]
    async fn handle_step_failure_or_replan(
        &self,
        run_id: &str,
        req: &StartRun,
        plan: &mut Plan,
        state: &mut RunState,
        step_idx: usize,
        recipe_step: &RecipeStepDef,
        step_meta: &PlannedStepMeta,
        err: &RingError,
    ) -> RingResult<bool> {
        let should_continue = self
            .handle_step_error_or_abort(run_id, req, plan, state, step_idx, recipe_step, err)
            .await?;
        if should_continue {
            return Ok(true);
        }
        if step_meta.on_error == "replan" && state.replans < 2 {
            self.try_replan_on_failure(run_id, req, plan, state, step_idx, err)
                .await?;
            return Ok(true);
        }
        Ok(false)
    }

    async fn try_replan_on_failure(
        &self,
        run_id: &str,
        req: &StartRun,
        plan: &mut Plan,
        state: &mut RunState,
        failed_idx: usize,
        err: &RingError,
    ) -> RingResult<()> {
        state.replans += 1;
        let failed_step_id = plan.steps[failed_idx].id.clone();
        let failed_step_tool = plan.steps[failed_idx].tool.clone();
        let mut cands: Vec<String> = Vec::new();
        let mut extra_families: Vec<&str> = Vec::new();
        for inst in &state.instances {
            if let Some(ref rid) = inst.recipe_id {
                if !cands.contains(rid) {
                    cands.push(rid.clone());
                }
                if let Some(rec) = self.recipes.iter().find(|r| &r.id == rid) {
                    if !extra_families.contains(&rec.family.as_str()) {
                        extra_families.push(rec.family.as_str());
                    }
                }
            }
        }
        for st in &plan.steps {
            if st.tool.starts_with("email_") && !extra_families.contains(&"email") {
                extra_families.push("email");
            }
        }
        if extra_families.is_empty() {
            extra_families.push("files");
        }
        let has_delegation_bots = !eligible_delegation_bots(&self.personas).is_empty();
        let catalogue = planner_use_catalogue(
            &req.prompt,
            &cands,
            &self.recipes,
            &extra_families,
            has_delegation_bots,
        );
        let recipe_descs: Vec<(String, String)> = self
            .recipes
            .iter()
            .filter(|r| r.valid)
            .map(|r| (r.id.clone(), r.description.clone()))
            .collect();
        let taint_summary = if state.taint.iter().any(|t| t.level == TaintLevel::Content) {
            "content taint active (only read-only or cannot_do recovery allowed)"
        } else {
            "no content taint"
        };
        let replan_ctx = format!(
            "Failed step '{}' ({}): {}. Taint state: {}. Completed steps: {}",
            failed_step_id,
            failed_step_tool,
            err.message,
            taint_summary,
            state.step_outputs.len()
        );
        let failed_step_agent = plan
            .steps
            .iter()
            .find(|s| s.id == failed_step_id)
            .map(|s| s.agent.as_str())
            .filter(|a| !a.is_empty())
            .unwrap_or("lead");
        let (mem_section, _) =
            self.load_prompt_memory(&req.user_id, Some(failed_step_agent), &req.prompt)?;
        let run_llm = self.llm_for_run(run_id);
        let entries = call_plan(
            run_llm.as_ref(),
            &req.prompt,
            &recipe_descs,
            &catalogue,
            Some(&replan_ctx),
            Some(&mem_section),
            &mut state.model_calls,
            &mut state.model_used,
        )
        .await?;

        let available_roots = self.roots.available_names();
        let prefix_start = state.instances.len();
        let mut replan_remaining = Vec::new();
        let expanded = self.expand_plan_entries_with_recipes(
            &entries,
            &BTreeMap::new(),
            &available_roots,
            &req.prompt,
            &state.taint,
            prefix_start,
            false,
            true,
            &mut replan_remaining,
        )?;
        for rline in replan_remaining {
            if rline.starts_with("Refused model-added") {
                self.record_audit(
                    run_id,
                    &req.user_id,
                    &req.client,
                    "ring_policy_denied",
                    json!({
                        "step_id": failed_step_id,
                        "tool": failed_step_tool,
                        "rule": "replan_taint_refusal",
                        "detail": rline,
                    }),
                )?;
            }
            state.remaining.push(rline);
        }

        if plan.steps.len() + expanded.steps.len() > self.config.max_plan_steps {
            return Err(RingError::new(
                "plan_too_long",
                format!(
                    "replan would reach {} steps, max is {}",
                    plan.steps.len() + expanded.steps.len(),
                    self.config.max_plan_steps
                ),
            ));
        }

        state.instances.extend(expanded.instances);
        for (k, v) in expanded.step_meta {
            state.step_meta.insert(k, v);
        }
        plan.steps.extend(expanded.steps);

        // C3-09: run Phase-1 pinned slot filling on any newly replanned instances and ensure
        // pins stay strictly within the original baseline pins.
        let mut combined_extra = state.extra_pins.clone();
        for sp in expanded.extra_pins.source_root {
            if !combined_extra.source_root.iter().any(|x| x == &sp) {
                combined_extra.source_root.push(sp);
            }
        }
        let baseline_pins = plan.pins.clone();
        let replan_pins = self
            .fill_all_pinned_slots(
                run_id,
                req,
                &BTreeMap::new(),
                &available_roots,
                true,
                &combined_extra,
                prefix_start,
                state,
                &mut plan.steps,
            )
            .await?;
        ensure_pins_within_baseline(&baseline_pins, &replan_pins)?;
        plan.pins = replan_pins;
        state.extra_pins = combined_extra;
        plan.slots = build_plan_slots(
            &state.instances,
            &state.slots,
            &self.recipes,
            &BTreeMap::new(),
            None,
        );
        plan.revision += 1;

        let audit_steps: Vec<Value> = plan
            .steps
            .iter()
            .map(|s| {
                json!({
                    "id": s.id,
                    "tool": s.tool,
                    "effect": s.effect,
                    "tier": s.tier,
                })
            })
            .collect();
        self.record_audit(
            run_id,
            &req.user_id,
            &req.client,
            "ring_plan",
            json!({
                "plan_id": plan.plan_id,
                "revision": plan.revision,
                "source": "replan",
                "pins": plan.pins,
                "steps": audit_steps,
            }),
        )?;
        let mut ev_payload = json!({ "run_id": run_id, "plan": plan });
        if !expanded.cannot_do_lines.is_empty() {
            if let Some(obj) = ev_payload.as_object_mut() {
                obj.insert("cannot_do".into(), json!(expanded.cannot_do_lines));
            }
        }
        self.emit_persisted(run_id, "plan", ev_payload)?;
        self.sync_to_live_plan(run_id, plan, state);
        self.emit_checkpoint(run_id, RunStatus::Running, plan, state, &failed_step_id)?;
        Ok(())
    }

    #[allow(clippy::too_many_arguments)]
    fn expand_plan_entries_with_recipes(
        &self,
        entries: &[PlanEntry],
        adhoc_recipes: &BTreeMap<String, Recipe>,
        available_roots: &[String],
        prompt: &str,
        taint: &[Taint],
        prefix_start_idx: usize,
        planned_before_taint: bool,
        validate_replan: bool,
        remaining_out: &mut Vec<String>,
    ) -> RingResult<ExpandedPlan> {
        let mut out = ExpandedPlan::default();
        let mut inst_counter = prefix_start_idx;

        for entry in entries {
            if entry.use_tool == "cannot_do" {
                out.cannot_do_lines.push(entry.intent.clone());
                remaining_out.push(entry.intent.clone());
                continue;
            }

            let prefix = instance_prefix(inst_counter);
            inst_counter += 1;

            if let Some(rec) = self
                .recipes
                .iter()
                .find(|r| r.id == entry.use_tool)
                .or_else(|| adhoc_recipes.get(&entry.use_tool))
            {
                let mut added_for_inst = false;
                for rstep in &rec.steps {
                    let effect = find_tool(&rstep.tool).map(|t| t.effect).ok_or_else(|| {
                        RingError::invalid_input(format!("unknown ring tool '{}'", rstep.tool))
                    })?;
                    let tier = if validate_replan {
                        match validate_replanned_step(effect, &rstep.tool, Some(&rec.id), taint) {
                            Ok(t) => t,
                            Err(_) => {
                                remaining_out.push(format!(
                                    "Refused model-added {} step after content taint: {}",
                                    rstep.tool, entry.intent
                                ));
                                continue;
                            }
                        }
                    } else {
                        tier_for_recipe_step(
                            effect,
                            &rstep.tool,
                            Some(&rec.id),
                            taint,
                            planned_before_taint,
                        )
                    };
                    let sid = format!("{prefix}.{}", rstep.id);
                    out.steps.push(PlanStep {
                        id: sid.clone(),
                        recipe: Some(rec.id.clone()),
                        tool: rstep.tool.clone(),
                        title: rstep.title.clone(),
                        agent: rstep.agent.clone().unwrap_or_else(|| "lead".to_owned()),
                        effect,
                        tier,
                        args: Value::Object(
                            rstep
                                .args
                                .iter()
                                .map(|(k, v)| (k.clone(), v.clone()))
                                .collect(),
                        ),
                        fill: rstep.fill.clone(),
                        status: StepStatus::Pending,
                    });
                    out.step_meta.insert(
                        sid.clone(),
                        PlannedStepMeta {
                            step_id: sid,
                            instance: prefix.clone(),
                            recipe_step_id: rstep.id.clone(),
                            on_error: rstep.on_error.clone(),
                            hint: rstep.hint.clone(),
                            context: rstep.context.clone(),
                            planned_before_taint,
                            is_loose: false,
                        },
                    );
                    added_for_inst = true;
                }
                if added_for_inst {
                    out.instances.push(PlanInstanceMeta {
                        prefix,
                        recipe_id: Some(rec.id.clone()),
                        intent: entry.intent.clone(),
                        started: false,
                        missing_slot_reason: None,
                    });
                }
            } else if let Some(spec) = find_tool(&entry.use_tool) {
                let tier = if validate_replan {
                    match validate_replanned_step(spec.effect, spec.name, None, taint) {
                        Ok(t) => t,
                        Err(_) => {
                            remaining_out.push(format!(
                                "Refused model-added {} step after content taint: {}",
                                spec.name, entry.intent
                            ));
                            continue;
                        }
                    }
                } else {
                    tier_for_recipe_step(spec.effect, spec.name, None, taint, planned_before_taint)
                };

                if planned_before_taint
                    && matches!(
                        spec.name,
                        "search_files" | "list_dir" | "copy_files" | "move_files"
                    )
                {
                    for vp in extract_prompt_source_roots(prompt, available_roots) {
                        if !out.extra_pins.source_root.iter().any(|p| p == &vp) {
                            out.extra_pins.source_root.push(vp);
                        }
                    }
                }

                let full_schema = (spec.schema)(&SchemaCtx::new());
                let fill_keys: Vec<String> = full_schema
                    .get("properties")
                    .and_then(|v| v.as_object())
                    .map(|m| m.keys().cloned().collect())
                    .unwrap_or_default();
                let sid = format!("{prefix}.{}", spec.name);
                out.steps.push(PlanStep {
                    id: sid.clone(),
                    recipe: None,
                    tool: spec.name.to_owned(),
                    title: entry.intent.clone(),
                    agent: "lead".to_owned(),
                    effect: spec.effect,
                    tier,
                    args: json!({}),
                    fill: fill_keys,
                    status: StepStatus::Pending,
                });
                out.step_meta.insert(
                    sid.clone(),
                    PlannedStepMeta {
                        step_id: sid,
                        instance: prefix.clone(),
                        recipe_step_id: spec.name.to_owned(),
                        // email_read before a successful email_search fails
                        // handle validation; replan so the model can search
                        // first instead of aborting the run (S02).
                        on_error: if spec.name == "email_read" {
                            "replan".to_owned()
                        } else {
                            "abort".to_owned()
                        },
                        hint: Some(entry.intent.clone()),
                        context: Vec::new(),
                        planned_before_taint,
                        is_loose: true,
                    },
                );
                out.instances.push(PlanInstanceMeta {
                    prefix,
                    recipe_id: None,
                    intent: entry.intent.clone(),
                    started: false,
                    missing_slot_reason: None,
                });
            } else {
                return Err(RingError::invalid_input(format!(
                    "planner selected unknown entry '{}'",
                    entry.use_tool
                )));
            }
        }

        Ok(out)
    }

    #[allow(clippy::too_many_arguments)]
    async fn fill_all_pinned_slots(
        &self,
        run_id: &str,
        req: &StartRun,
        adhoc_recipes: &BTreeMap<String, Recipe>,
        available_roots: &[String],
        is_planner: bool,
        extra_pins: &PlanPins,
        start_inst_idx: usize,
        state: &mut RunState,
        steps: &mut [PlanStep],
    ) -> RingResult<PlanPins> {
        let today_str = Local::now().format("%Y-%m-%d").to_string();
        let mut merged_extra = extra_pins.clone();

        for (idx, inst) in state.instances.iter_mut().enumerate() {
            if idx < start_inst_idx {
                continue;
            }
            let inst_pos = idx + 1;
            if let Some(ref rid) = inst.recipe_id {
                let Some(rec) = self
                    .recipes
                    .iter()
                    .find(|r| &r.id == rid)
                    .or_else(|| adhoc_recipes.get(rid))
                else {
                    continue;
                };
                let active_bot = rec
                    .steps
                    .first()
                    .and_then(|s| s.agent.as_deref())
                    .filter(|a| !a.is_empty())
                    .unwrap_or("lead");
                let (pinned_mem_section, preferred_dest) =
                    self.load_pinned_slot_memory(&req.user_id, Some(active_bot), &req.prompt)?;
                if rec.id == "doc_summary"
                    && folder_mentions(&req.prompt, available_roots).is_empty()
                {
                    for r in available_roots {
                        let root_vp = format!("{r}:/");
                        if !merged_extra.source_root.iter().any(|p| p == &root_vp) {
                            merged_extra.source_root.push(root_vp);
                        }
                    }
                }
                let mut slot_values: BTreeMap<String, Value> = BTreeMap::new();
                let mut missing_msg: Option<String> = None;
                let code_pins = if is_planner {
                    crate::ring::router::pin_planner_slot_values(&req.prompt, rec, available_roots)
                } else {
                    crate::ring::router::pin_explicit_slot_values(&req.prompt, rec, available_roots)
                };
                let preseeded = state.slots.get(&inst.prefix).cloned().unwrap_or_default();
                let has_pinned = rec.slots.values().any(|s| s.pin.is_some());
                let has_unfilled_pinned = rec
                    .slots
                    .iter()
                    .any(|(sname, sdef)| sdef.pin.is_some() && !preseeded.contains_key(sname));
                if has_pinned {
                    let mut p1_ctx = String::new();
                    // S3: Phase-1 pins see ONLY original prompt, memory (via system heading), and
                    // code-generated structural labels (instance/index/recipe/TOML title) — never planner intent.
                    if is_planner {
                        let step_label = rec
                            .steps
                            .first()
                            .map(|s| s.title.as_str())
                            .unwrap_or(rec.title.as_str());
                        p1_ctx.push_str(&format!(
                            "Target step: instance={} index={} recipe={} label={}\n",
                            inst.prefix, inst_pos, rec.id, step_label
                        ));
                    }
                    let summary_opt = if p1_ctx.is_empty() {
                        None
                    } else {
                        Some(p1_ctx.as_str())
                    };
                    let pinned_raw = if has_unfilled_pinned {
                        let run_llm = self.llm_for_run(run_id);
                        fill_slots(
                            run_llm.as_ref(),
                            rec,
                            &req.prompt,
                            available_roots,
                            true,
                            summary_opt,
                            pinned_mem_section.as_deref(),
                            &mut state.model_calls,
                            &mut state.model_used,
                        )
                        .await?
                    } else {
                        BTreeMap::new()
                    };

                    for (sname, sdef) in &rec.slots {
                        if sdef.pin.is_some() {
                            let model_val_owned: Option<Value> =
                                if let Some(preset) = preseeded.get(sname) {
                                    Some(preset.clone())
                                } else {
                                    match code_pins.get(sname) {
                                        Some(pin)
                                            if matches!(
                                                sdef.slot_type.as_str(),
                                                "vpath_dir" | "vpath_file"
                                            ) =>
                                        {
                                            Some(crate::ring::router::merge_vpath_slot_pin(
                                                pin,
                                                pinned_raw.get(sname),
                                            ))
                                        }
                                        Some(pin) => Some(pin.clone()),
                                        None => pinned_raw.get(sname).cloned(),
                                    }
                                };
                            let val = resolve_slot_value(
                                sname,
                                sdef,
                                model_val_owned.as_ref(),
                                preferred_dest.as_deref(),
                                &mut missing_msg,
                            );
                            let had_missing = missing_msg.is_some();
                            let resolved = resolve_contact_slot_if_needed(
                                &self.store,
                                &req.user_id,
                                sdef,
                                val,
                                true,
                                &mut missing_msg,
                            )?;
                            if !had_missing {
                                self.maybe_emit_missing_contact(
                                    run_id,
                                    sname,
                                    sdef,
                                    missing_msg.as_deref(),
                                );
                            }
                            slot_values.insert(sname.clone(), resolved);
                        }
                    }
                    // file_sort sorts in place unless the prompt names another
                    // destination; the static default would scatter F03 to Sorted.
                    if rec.id == "file_sort"
                        && !code_pins.contains_key("dest")
                        && slot_values.contains_key("dest")
                    {
                        let lower = req.prompt.to_ascii_lowercase();
                        if !lower.contains("desktop") && !lower.contains("sorted") {
                            if let Some(source) = slot_values.get("source").cloned() {
                                slot_values.insert("dest".to_owned(), source);
                            }
                        }
                    }
                    // file_archive places the zip inside the source folder when the
                    // prompt names no destination; the static default would write to downloads:/archive.zip.
                    if rec.id == "file_archive"
                        && !code_pins.contains_key("archive")
                        && slot_values.contains_key("archive")
                    {
                        if let Some(source) = slot_values.get("source").and_then(|v| v.as_str()) {
                            let zip_name = pinned_raw
                                .get("archive")
                                .and_then(|v| v.as_str())
                                .and_then(|s| s.rsplit('/').next())
                                .filter(|name| {
                                    !name.is_empty()
                                        && !name.contains("..")
                                        && name.to_ascii_lowercase().ends_with(".zip")
                                })
                                .unwrap_or("archive.zip");
                            let base = source.trim_end_matches('/');
                            slot_values.insert(
                                "archive".to_owned(),
                                Value::String(format!("{base}/{zip_name}")),
                            );
                        }
                    }
                }
                for st in steps.iter_mut() {
                    if state
                        .step_meta
                        .get(&st.id)
                        .is_some_and(|m| m.instance == inst.prefix)
                    {
                        st.title = render_best_effort_title(
                            &st.title,
                            &slot_values,
                            &rec.slots,
                            &req.user_id,
                            &today_str,
                        );
                    }
                }
                if let Some(msg) = missing_msg {
                    inst.missing_slot_reason = Some(msg.clone());
                    state.remaining.push(msg);
                    for st in steps.iter_mut() {
                        if state
                            .step_meta
                            .get(&st.id)
                            .is_some_and(|m| m.instance == inst.prefix)
                        {
                            st.status = StepStatus::Skipped;
                        }
                    }
                } else {
                    state.slots.insert(inst.prefix.clone(), slot_values);
                }
            } else {
                // Loose email_draft binds its `to` recipients at plan time (SECURITY S3 Layer 3).
                let is_loose_email_draft = steps.iter().any(|st| {
                    st.tool == "email_draft"
                        && state
                            .step_meta
                            .get(&st.id)
                            .is_some_and(|m| m.instance == inst.prefix)
                });
                if is_loose_email_draft {
                    let mut synth_slots = BTreeMap::new();
                    synth_slots.insert(
                        "to".to_owned(),
                        SlotDef {
                            slot_type: "contact".to_owned(),
                            values: Vec::new(),
                            required: true,
                            default: None,
                            description: "Recipient email contact(s)".to_owned(),
                            pin: Some("recipient".to_owned()),
                        },
                    );
                    let synth_recipe = Recipe {
                        id: "loose_email_draft".to_owned(),
                        title: "Draft email".to_owned(),
                        description: "Extract recipient for draft email".to_owned(),
                        family: "email".to_owned(),
                        priority: 50,
                        matcher: RecipeMatch {
                            any: vec![".*".to_owned()],
                            all: Vec::new(),
                            none: Vec::new(),
                            examples: Vec::new(),
                            verbs: Vec::new(),
                        },
                        slots: synth_slots,
                        steps: Vec::new(),
                        finish: None,
                        valid: true,
                        compiled_any: Vec::new(),
                        compiled_all: Vec::new(),
                        compiled_none: Vec::new(),
                    };
                    let (pinned_mem_section, _) =
                        self.load_pinned_slot_memory(&req.user_id, Some("lead"), &req.prompt)?;
                    let p1_ctx = format!(
                        "Target step: instance={} index={} recipe=loose_email_draft label=Draft email\n",
                        inst.prefix, inst_pos
                    );
                    let run_llm = self.llm_for_run(run_id);
                    let pinned_raw = fill_slots(
                        run_llm.as_ref(),
                        &synth_recipe,
                        &req.prompt,
                        available_roots,
                        true,
                        Some(p1_ctx.as_str()),
                        pinned_mem_section.as_deref(),
                        &mut state.model_calls,
                        &mut state.model_used,
                    )
                    .await?;
                    let mut missing_msg = None;
                    let sdef = &synth_recipe.slots["to"];
                    let val = resolve_slot_value(
                        "to",
                        sdef,
                        pinned_raw.get("to"),
                        None,
                        &mut missing_msg,
                    );
                    let had_missing = missing_msg.is_some();
                    let resolved = resolve_contact_slot_if_needed(
                        &self.store,
                        &req.user_id,
                        sdef,
                        val,
                        true,
                        &mut missing_msg,
                    )?;
                    if !had_missing {
                        self.maybe_emit_missing_contact(run_id, "to", sdef, missing_msg.as_deref());
                    }
                    if let Some(msg) = missing_msg {
                        inst.missing_slot_reason = Some(msg.clone());
                        state.remaining.push(msg);
                        for st in steps.iter_mut() {
                            if state
                                .step_meta
                                .get(&st.id)
                                .is_some_and(|m| m.instance == inst.prefix)
                            {
                                st.status = StepStatus::Skipped;
                            }
                        }
                    } else if let Some(addr) = resolved.as_str() {
                        let arr = json!([addr]);
                        state
                            .slots
                            .entry(inst.prefix.clone())
                            .or_default()
                            .insert("to".to_owned(), arr.clone());
                        for st in steps.iter_mut() {
                            if st.tool == "email_draft"
                                && state
                                    .step_meta
                                    .get(&st.id)
                                    .is_some_and(|m| m.instance == inst.prefix)
                            {
                                if let Some(obj) = st.args.as_object_mut() {
                                    obj.insert("to".to_owned(), arr.clone());
                                }
                                st.fill.retain(|k| k != "to");
                            }
                        }
                    }
                }
            }
        }

        let inst_refs: Vec<(String, Option<&Recipe>)> = state
            .instances
            .iter()
            .filter(|i| i.missing_slot_reason.is_none())
            .map(|i| {
                let rec = i.recipe_id.as_deref().and_then(|rid| {
                    self.recipes
                        .iter()
                        .find(|r| r.id == rid)
                        .or_else(|| adhoc_recipes.get(rid))
                });
                (i.prefix.clone(), rec)
            })
            .collect();
        state.extra_pins = merged_extra.clone();
        Ok(collect_pins_from_slot_maps(
            &inst_refs,
            &state.slots,
            &merged_extra,
        ))
    }

    #[allow(clippy::too_many_arguments)]
    async fn fill_instance_other_slots(
        &self,
        req: &StartRun,
        prefix: &str,
        adhoc_recipes: &BTreeMap<String, Recipe>,
        schema_ctx: &SchemaCtx,
        state: &mut RunState,
        plan: &mut Plan,
        today_str: &str,
    ) -> RingResult<Option<String>> {
        let recipe_id = state
            .instances
            .iter()
            .find(|i| i.prefix == prefix)
            .and_then(|i| i.recipe_id.clone());
        let Some(rid) = recipe_id else {
            return Ok(None);
        };
        let Some(rec) = self
            .recipes
            .iter()
            .find(|r| r.id == rid)
            .or_else(|| adhoc_recipes.get(&rid))
        else {
            return Ok(None);
        };

        let latest_email = rec.id == "email_summarize" && is_latest_request(&req.prompt);
        let has_unfilled = rec.slots.iter().any(|(name, def)| {
            def.pin.is_none()
                && !state
                    .slots
                    .get(prefix)
                    .map(|m| m.contains_key(name))
                    .unwrap_or(false)
        });
        if has_unfilled {
            let mut state_summary = build_instance_state_summary(schema_ctx, state);
            if plan.source == PlanSource::Planner {
                append_planner_instance_context(&mut state_summary, prefix, state);
            }
            let available_roots = self.roots.available_names();
            let active_bot = rec
                .steps
                .first()
                .and_then(|s| s.agent.as_deref())
                .filter(|a| !a.is_empty())
                .unwrap_or("lead");
            let (mem_section, preferred_dest) =
                self.load_prompt_memory(&req.user_id, Some(active_bot), &req.prompt)?;
            let run_llm = self.llm_for_run(&plan.run_id);
            let other_raw = fill_slots(
                run_llm.as_ref(),
                rec,
                &req.prompt,
                &available_roots,
                false,
                if state_summary.is_empty() {
                    None
                } else {
                    Some(state_summary.as_str())
                },
                Some(&mem_section),
                &mut state.model_calls,
                &mut state.model_used,
            )
            .await?;

            let mut missing_msg: Option<String> = None;
            let code_pins = if plan.source == PlanSource::Planner {
                crate::ring::router::pin_planner_slot_values(&req.prompt, rec, &available_roots)
            } else {
                crate::ring::router::pin_explicit_slot_values(&req.prompt, rec, &available_roots)
            };
            let entry = state.slots.entry(prefix.to_owned()).or_default();
            for (sname, sdef) in &rec.slots {
                if sdef.pin.is_none() {
                    let val = if latest_email && sname == "query" {
                        Value::String(String::new())
                    } else if let Some(pinned) = code_pins.get(sname) {
                        pinned.clone()
                    } else {
                        resolve_slot_value(
                            sname,
                            sdef,
                            other_raw.get(sname),
                            preferred_dest.as_deref(),
                            &mut missing_msg,
                        )
                    };
                    let resolved = resolve_contact_slot_if_needed(
                        &self.store,
                        &req.user_id,
                        sdef,
                        val,
                        rec.id != "email_summarize" || sname != "sender",
                        &mut missing_msg,
                    )?;
                    entry.insert(sname.clone(), resolved);
                }
            }

            if let Some(need_msg) = missing_msg {
                for st in &mut plan.steps {
                    let belongs = state
                        .step_meta
                        .get(&st.id)
                        .map(|m| m.instance == prefix)
                        .unwrap_or_else(|| st.id.starts_with(&format!("{prefix}.")));
                    if belongs && st.status == StepStatus::Pending {
                        st.status = StepStatus::Skipped;
                    }
                }
                return Ok(Some(need_msg));
            }
        }
        if latest_email {
            state
                .slots
                .entry(prefix.to_owned())
                .or_default()
                .insert("query".into(), Value::String(String::new()));
        }

        // Refresh pending step titles of this instance with Phase-2 slots.
        let s_map = state.slots.get(prefix).cloned().unwrap_or_default();
        for st in &mut plan.steps {
            let belongs = state
                .step_meta
                .get(&st.id)
                .map(|m| m.instance == prefix)
                .unwrap_or_else(|| st.id.starts_with(&format!("{prefix}.")));
            if belongs && st.status == StepStatus::Pending {
                let user_edited = state
                    .step_meta
                    .get(&st.id)
                    .is_some_and(|m| m.hint.as_deref() == Some(st.title.as_str()));
                if !user_edited {
                    st.title = render_best_effort_title(
                        &st.title,
                        &s_map,
                        &rec.slots,
                        &req.user_id,
                        today_str,
                    );
                }
            }
        }
        Ok(None)
    }

    fn resolve_step_def(
        &self,
        plan_step: &PlanStep,
        meta: &PlannedStepMeta,
        recipe_opt: Option<&Recipe>,
    ) -> RecipeStepDef {
        if !meta.is_loose {
            if let Some(rec) = recipe_opt {
                if let Some(rs) = rec.steps.iter().find(|s| s.id == meta.recipe_step_id) {
                    let mut cloned = rs.clone();
                    if meta.hint.is_some() {
                        cloned.hint = meta.hint.clone();
                    }
                    return cloned;
                }
            }
        }
        let args_map = plan_step
            .args
            .as_object()
            .map(|o| o.iter().map(|(k, v)| (k.clone(), v.clone())).collect())
            .unwrap_or_default();
        RecipeStepDef {
            id: meta.recipe_step_id.clone(),
            tool: plan_step.tool.clone(),
            title: plan_step.title.clone(),
            args: args_map,
            fill: plan_step.fill.clone(),
            hint: meta.hint.clone().or_else(|| Some(plan_step.title.clone())),
            context: meta.context.clone(),
            agent: Some(plan_step.agent.clone()),
            on_error: meta.on_error.clone(),
            effect: Some(plan_step.effect),
            only_when_slot: None,
            only_when_nonempty: None,
        }
    }

    #[allow(clippy::too_many_arguments)]
    async fn wait_for_ring_approval(
        &self,
        run_id: &str,
        req: &StartRun,
        step_id: &str,
        tool_name: &str,
        effect: Effect,
        tier: Tier,
        step_title: &str,
        rendered_args: &Value,
        preview_val: &Value,
        plan: &mut Plan,
        state: &mut RunState,
        cancel: &CancelSignal,
    ) -> RingResult<RingApprovalDecision> {
        if tier == Tier::None {
            return Ok(RingApprovalDecision::Proceed(DecisionExtras::default()));
        }
        if tier == Tier::Safe && req.auto_approve == AutoApprove::Safe {
            let approval_id = ApprovalId::new().0;
            self.emit_persisted(
                run_id,
                "approval_resolved",
                json!({
                    "run_id": run_id,
                    "id": approval_id,
                    "decision": "auto_allowed",
                    "by": "policy",
                }),
            )?;
            return Ok(RingApprovalDecision::Proceed(DecisionExtras::default()));
        }

        let approval_id = ApprovalId::new().0;
        let expires_at = (Utc::now()
            + ChronoDuration::seconds(self.config.approval_timeout_secs as i64))
        .to_rfc3339_opts(chrono::SecondsFormat::Secs, true);
        let taint_levels: Vec<&str> = state
            .taint
            .iter()
            .map(|t| match t.level {
                TaintLevel::Names => "names",
                TaintLevel::Content => "content",
            })
            .collect();
        let preview_sha256 = hex::encode(Sha256::digest(canonical_json(preview_val).as_bytes()));

        self.record_audit(
            run_id,
            &req.user_id,
            &req.client,
            "ring_approval_requested",
            json!({
                "approval_id": approval_id,
                "step_id": step_id,
                "tool": tool_name,
                "tier": tier,
                "effect": effect,
                "taint_levels": taint_levels,
                "preview_sha256": preview_sha256,
            }),
        )?;

        let rx = self
            .approvals
            .register_request_for_user(
                ApprovalRequest {
                    id: approval_id.clone(),
                    tool: tool_name.to_owned(),
                    args: json!({
                        "ring": true,
                        "run_id": run_id,
                        "step_id": step_id,
                        "tier": tier,
                        "effect": effect,
                        "taint": state.taint,
                        "summary": step_title,
                        "preview": preview_val,
                    }),
                    risk: risk_for_tier(tier).to_owned(),
                },
                Some(req.user_id.clone()),
            )
            .map_err(RingError::from)?;

        if let Some(st) = plan.steps.iter_mut().find(|s| s.id == step_id) {
            st.status = StepStatus::WaitingApproval;
        }
        state.waiting_step_id = Some(step_id.to_owned());
        self.sync_to_live_plan(run_id, plan, state);

        let live_handle = self
            .live_runs
            .lock()
            .ok()
            .and_then(|g| g.get(run_id).cloned());
        if let Some(ref h) = live_handle {
            let live = h
                .lock()
                .map_err(|_| RingError::internal("live plan mutex poisoned"))?;
            let persisted_state = RunState {
                slots: live.slots.clone(),
                instances: live.instances.clone(),
                step_meta: live.step_meta.clone(),
                extra_pins: live.extra_pins.clone(),
                plan_version: live.plan_version,
                ..state.clone()
            };
            let plan_json = serde_json::to_string(&live.plan)
                .map_err(|e| RingError::internal(format!("failed serializing plan: {e}")))?;
            let state_json = serde_json::to_string(&persisted_state)
                .map_err(|e| RingError::internal(format!("failed serializing state: {e}")))?;
            self.store.update_run_plan_and_state(
                run_id,
                RunStatus::WaitingApproval,
                Some(&plan_json),
                &state_json,
            )?;
        } else {
            let plan_json = serde_json::to_string(plan)
                .map_err(|e| RingError::internal(format!("failed serializing plan: {e}")))?;
            let state_json = serde_json::to_string(state)
                .map_err(|e| RingError::internal(format!("failed serializing state: {e}")))?;
            self.store.update_run_plan_and_state(
                run_id,
                RunStatus::WaitingApproval,
                Some(&plan_json),
                &state_json,
            )?;
        }

        self.emit_persisted(
            run_id,
            "approval_required",
            json!({
                "run_id": run_id,
                "id": approval_id,
                "step_id": step_id,
                "tool": tool_name,
                "args": redact_value(rendered_args).sanitized,
                "risk": risk_for_tier(tier),
                "effect": effect,
                "tier": tier,
                "summary": step_title,
                "taint": state.taint,
                "preview": preview_val,
                "expires_at": expires_at,
            }),
        )?;

        let thread_id = self
            .store
            .get_run(run_id)
            .ok()
            .flatten()
            .and_then(|r| r.thread_id);
        let tier_str = match tier {
            Tier::None => "none",
            Tier::Safe => "safe",
            Tier::Confirm => "confirm",
            Tier::Strict => "strict",
        };
        let allow_always = tier != Tier::Strict;
        let card_body = preview_val
            .get("kind")
            .and_then(|v| v.as_str())
            .map(|k| format!("Review pending {k} action for {tool_name}."))
            .unwrap_or_else(|| format!("Review pending action for {tool_name}."));
        let card_payload = json!({
            "approval_id": &approval_id,
            "tier": tier_str,
            "tool": tool_name,
            "allow_always": allow_always,
        });
        let routine_run_opt = self.store.get_routine_run_by_run_id(run_id).ok().flatten();
        let is_routine_run = routine_run_opt.is_some() || req.client == "routine";
        let routine_id_opt = routine_run_opt.as_ref().map(|r| r.routine_id.as_str());
        let (card_id, card_expires_at) = if is_routine_run {
            let card = self.store.insert_routine_approval_card(
                thread_id.as_deref(),
                Some(run_id),
                &req.user_id,
                Some(&approval_id),
                &card_payload.to_string(),
                None,
            );
            match card {
                Ok(c) => (c.card_id, c.expires_at),
                Err(_) => (generate_prefixed_id("crd_", 12), None),
            }
        } else {
            let card_id = self
                .store
                .insert_card(
                    thread_id.as_deref(),
                    Some(run_id),
                    &req.user_id,
                    "approval",
                    Some(&approval_id),
                    None,
                    &card_payload.to_string(),
                )
                .map(|c| c.card_id)
                .unwrap_or_else(|_| generate_prefixed_id("crd_", 12));
            (card_id, None)
        };
        if let Some(ref rrn) = routine_run_opt {
            let _ = self.store.update_routine_run(
                &rrn.id,
                None,
                None,
                None,
                Some("pending_approval"),
                Some("needs_attention"),
                None,
                None,
                None,
            );
        }
        self.emit_persisted(
            run_id,
            "card",
            json!({
                "run_id": run_id,
                "card_id": &card_id,
                "thread_id": &thread_id,
                "kind": "approval",
                "title": step_title,
                "body": &card_body,
                "status": "pending",
                "is_routine": is_routine_run,
                "expires_at": card_expires_at,
                "payload": &card_payload,
            }),
        )?;
        let inbox_source = if is_routine_run { "routine" } else { "run" };
        let item_id = self
            .store
            .insert_inbox_item(
                None,
                &req.user_id,
                "needs_you",
                inbox_source,
                thread_id.as_deref(),
                Some(run_id),
                routine_id_opt,
                Some(&card_id),
                step_title,
                &card_body,
                &json!({
                    "card_id": &card_id,
                    "approval_id": &approval_id,
                    "routine_id": routine_id_opt,
                })
                .to_string(),
            )
            .unwrap_or_else(|_| generate_prefixed_id("inb_", 12));
        self.emit_persisted(
            run_id,
            "inbox_item",
            json!({
                "item_id": item_id,
                "tab": "needs_you",
                "source": inbox_source,
                "routine_id": routine_id_opt,
                "thread_id": &thread_id,
                "run_id": run_id,
                "title": step_title,
                "summary": &card_body,
                "ref_json": {
                    "card_id": &card_id,
                    "approval_id": &approval_id,
                    "routine_id": routine_id_opt,
                },
                "created_at": now_utc_rfc3339(),
            }),
        )?;

        let outcome = self
            .approvals
            .wait_for_decision(
                &approval_id,
                rx,
                Duration::from_secs(self.config.approval_timeout_secs),
                cancel,
            )
            .await;
        let extras = self.take_decision_extras(&approval_id);
        let was_edited = extras.edits.is_some();

        self.pull_from_live_plan(run_id, plan, state);
        state.waiting_step_id = None;
        self.store
            .update_run_status(run_id, RunStatus::Running, None, None)?;

        match outcome {
            ApprovalOutcome::Cancelled => {
                if let Some(st) = plan.steps.iter_mut().find(|s| s.id == step_id) {
                    st.status = StepStatus::Pending;
                }
                let _ = self.store.update_card_status(&card_id, "inactive", None);
                let _ = self.emit_persisted(
                    run_id,
                    "card",
                    json!({
                        "run_id": run_id,
                        "card_id": &card_id,
                        "thread_id": &thread_id,
                        "kind": "approval",
                        "title": step_title,
                        "body": "This approval is no longer active.",
                        "status": "inactive",
                        "expires_at": Value::Null,
                        "payload": &card_payload,
                    }),
                );
                Ok(RingApprovalDecision::Cancelled)
            }
            ApprovalOutcome::Denied | ApprovalOutcome::TimedOut => {
                let (decision_str, err_code, err_msg) = if outcome == ApprovalOutcome::TimedOut {
                    ("timed_out", "approval_timeout", "approval timed out")
                } else {
                    ("denied", "approval_denied", "user denied approval")
                };
                self.record_audit(
                    run_id,
                    &req.user_id,
                    &req.client,
                    "ring_approval_resolved",
                    json!({
                        "approval_id": approval_id,
                        "decision": decision_str,
                        "by": req.user_id,
                        "edited": false,
                        "excluded_ops": [],
                    }),
                )?;
                self.emit_persisted(
                    run_id,
                    "approval_resolved",
                    json!({
                        "run_id": run_id,
                        "id": approval_id,
                        "decision": decision_str,
                        "by": req.user_id,
                    }),
                )?;
                let _ = self.store.update_card_status(
                    &card_id,
                    "denied",
                    Some(&json!({ "decision": decision_str }).to_string()),
                );
                self.emit_persisted(
                    run_id,
                    "card",
                    json!({
                        "run_id": run_id,
                        "card_id": &card_id,
                        "thread_id": &thread_id,
                        "kind": "approval",
                        "title": step_title,
                        "body": &card_body,
                        "status": "denied",
                        "expires_at": Value::Null,
                        "payload": &card_payload,
                    }),
                )?;
                Ok(RingApprovalDecision::Denied { err_code, err_msg })
            }
            ApprovalOutcome::Allowed => {
                if let Some(ref rrn) = routine_run_opt {
                    let _ = self.store.update_routine_run(
                        &rrn.id,
                        None,
                        None,
                        None,
                        Some("notified"),
                        Some("running"),
                        None,
                        None,
                        None,
                    );
                }
                self.record_audit(
                    run_id,
                    &req.user_id,
                    &req.client,
                    "ring_approval_resolved",
                    json!({
                        "approval_id": approval_id,
                        "decision": "allowed",
                        "by": req.user_id,
                        "edited": was_edited,
                        "excluded_ops": extras.exclude_ops,
                    }),
                )?;
                self.emit_persisted(
                    run_id,
                    "approval_resolved",
                    json!({
                        "run_id": run_id,
                        "id": approval_id,
                        "decision": "allowed",
                        "by": req.user_id,
                    }),
                )?;
                let _ = self.store.update_card_status(
                    &card_id,
                    "resolved",
                    Some(&json!({ "decision": "allowed" }).to_string()),
                );
                self.emit_persisted(
                    run_id,
                    "card",
                    json!({
                        "run_id": run_id,
                        "card_id": &card_id,
                        "thread_id": &thread_id,
                        "kind": "approval",
                        "title": step_title,
                        "body": &card_body,
                        "status": "resolved",
                        "expires_at": Value::Null,
                        "payload": &card_payload,
                    }),
                )?;
                Ok(RingApprovalDecision::Proceed(extras))
            }
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn record_step_denied(
        &self,
        run_id: &str,
        req: &StartRun,
        step_id: &str,
        tool_name: &str,
        err_code: &str,
        err_msg: &str,
        duration_ms: u64,
    ) -> RingResult<()> {
        self.record_audit(
            run_id,
            &req.user_id,
            &req.client,
            "ring_step_result",
            json!({
                "step_id": step_id,
                "tool": tool_name,
                "status": "denied",
                "artifact_ids": [],
                "taint_added": [],
                "error": { "code": err_code, "message": err_msg },
            }),
        )?;
        self.emit_persisted(
            run_id,
            "step_result",
            json!({
                "run_id": run_id,
                "step_id": step_id,
                "status": "denied",
                "summary": err_msg,
                "output_preview": Value::Null,
                "artifacts": [],
                "taint_added": [],
                "duration_ms": duration_ms,
                "error": { "code": err_code, "message": err_msg },
            }),
        )?;
        Ok(())
    }

    async fn render_completed_summary(
        &self,
        run_id: &str,
        req: &StartRun,
        plan: &Plan,
        adhoc_recipes: &BTreeMap<String, Recipe>,
        state: &mut RunState,
        today_str: &str,
    ) -> RingResult<String> {
        let mut rendered_finishes: Vec<String> = Vec::new();
        let mut needs_prose = false;

        for inst in &state.instances {
            if let Some(ref rid) = inst.recipe_id {
                if let Some(rec) = self
                    .recipes
                    .iter()
                    .find(|r| &r.id == rid)
                    .or_else(|| adhoc_recipes.get(rid))
                {
                    if let Some(finish_tmpl) =
                        rec.finish.as_ref().and_then(|f| f.summary.as_deref())
                    {
                        let slots_map = state.slots.get(&inst.prefix).cloned().unwrap_or_default();
                        let scoped_outputs =
                            instance_step_outputs(&state.step_outputs, &inst.prefix);
                        let tctx = TemplateCtx {
                            slots: &slots_map,
                            slot_defs: &rec.slots,
                            step_outputs: &scoped_outputs,
                            facts: &state.facts,
                            run_user: &req.user_id,
                            run_date: today_str,
                        };
                        rendered_finishes.push(
                            render_string(finish_tmpl, &tctx)
                                .unwrap_or_else(|_| format!("Completed {}.", rec.title)),
                        );
                    } else {
                        needs_prose = true;
                    }
                }
            } else {
                let is_side_effect = plan.steps.iter().any(|s| {
                    state
                        .step_meta
                        .get(&s.id)
                        .is_some_and(|m| m.instance == inst.prefix)
                        && matches!(s.effect, Effect::LocalWrite | Effect::Send)
                });
                if !is_side_effect {
                    needs_prose = true;
                }
            }
        }

        if !needs_prose && !rendered_finishes.is_empty() {
            return Ok(rendered_finishes.join(" "));
        }
        if self.config.executor == RingExecutorMode::Loop
            && should_use_deterministic_loop_summary(&req.prompt, plan, state, needs_prose)
        {
            return Ok(format_deterministic_completed_summary(
                &rendered_finishes,
                plan,
                state,
            ));
        }
        if needs_prose {
            let primary_bot_id = plan
                .steps
                .iter()
                .rev()
                .find(|s| s.agent != "lead" && !s.agent.is_empty())
                .map(|s| s.agent.as_str())
                .unwrap_or("lead");
            let persona_opt = self.personas.iter().find(|p| p.id == primary_bot_id);
            let (mem_ctx, _) =
                self.load_prompt_memory(&req.user_id, Some(primary_bot_id), &req.prompt)?;
            let mem_opt = (!mem_ctx.trim().is_empty()).then_some(mem_ctx.as_str());
            let wrapped_outputs = serde_json::to_value(&state.step_outputs)
                .map(|v| sanitize_prose_context_value(&v))
                .map(|v| wrap_untrusted_context_value(&v))
                .unwrap_or_else(|_| Value::Object(serde_json::Map::new()));
            let ctx_text =
                serde_json::to_string_pretty(&wrapped_outputs).unwrap_or_else(|_| "{}".to_owned());
            let evidence = build_factual_evidence(&state.facts, &state.step_outputs);
            let verify_numerals = Self::should_verify_numerals(
                !state.facts.is_empty(),
                !state.step_outputs.is_empty(),
                true,
            );
            return self
                .call_verified_prose(
                    run_id,
                    "summary",
                    &req.prompt,
                    &ctx_text,
                    &evidence,
                    mem_opt,
                    persona_opt,
                    verify_numerals,
                    state,
                )
                .await;
        }
        Ok(format_deterministic_completed_summary(
            &rendered_finishes,
            plan,
            state,
        ))
    }

    fn build_native_loop_state(
        &self,
        active_bot: &str,
        mem_section: &str,
        handles_map: &BTreeMap<String, FileRecord>,
        prompt: &str,
        tools: Vec<sovereign_llm::ToolDefinition>,
        fallback_note: Option<&str>,
    ) -> NativeLoopState {
        let fallback_persona = RingBotPersona {
            id: active_bot.to_owned(),
            name: if active_bot == "lead" {
                "Ring Lead".to_owned()
            } else {
                active_bot.to_owned()
            },
            description: "On-device coordinator.".to_owned(),
            system_prompt: "You are Ring, a local assistant.".to_owned(),
            persona: "Calm, direct coordinator.".to_owned(),
            role_template: "lead".to_owned(),
            avatar_color: "teal".to_owned(),
            avatar_glyph: "monogram".to_owned(),
            greeting: String::new(),
            memory_cap_chars: 2400,
            ring_tools: Vec::new(),
        };
        let persona = self
            .personas
            .iter()
            .find(|p| p.id == active_bot)
            .unwrap_or(&fallback_persona);
        let system = build_cache_stable_system_prompt(
            persona,
            NATIVE_LOOP_RULES,
            self.domain_glossary.as_ref(),
        );
        let mut user_context = String::new();
        if !mem_section.trim().is_empty() {
            user_context.push_str("Memory and thread context:\n");
            user_context.push_str(mem_section.trim());
            user_context.push_str("\n\n");
        }
        let handles: Vec<String> = handles_map
            .values()
            .map(|record| format!("{}: {} ({})", record.h, record.name, record.path))
            .collect();
        if !handles.is_empty() {
            user_context.push_str("Available file handles:\n");
            user_context.push_str(&handles.join("\n"));
            user_context.push_str("\n\n");
        }
        if let Some(note) = fallback_note {
            user_context.push_str(note.trim());
            user_context.push_str("\n\n");
        }
        user_context.push_str("User request:\n");
        user_context.push_str(prompt);
        NativeLoopState {
            tools,
            messages: vec![
                ChatMessage::new(ChatRole::System, system),
                ChatMessage::new(ChatRole::User, user_context),
            ],
            tool_turns: 0,
            malformed_retry_used: false,
            previous_call: None,
            pending_call_id: None,
            last_failure: None,
            last_error_key: None,
            last_error_repeats: 0,
            locator_nudge_used: false,
            executed_tools: Vec::new(),
            last_locator_file: None,
            bot_id: active_bot.to_owned(),
            stream: true,
            corrections: 0,
            wrap_up: None,
            opening_len: 0,
            asked_other_route: false,
            asked_figures: false,
            asked_source: false,
            found_nothing: false,
            task: prompt.to_owned(),
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn try_promote_recipe_failure_to_loop(
        &self,
        run_id: &str,
        req: &StartRun,
        plan: &Plan,
        state: &mut RunState,
        schema_ctx: &SchemaCtx,
        failed_tool: &str,
        failed_err: &str,
        native_loop: &mut Option<NativeLoopState>,
    ) -> RingResult<bool> {
        if self.config.executor != RingExecutorMode::Loop || native_loop.is_some() {
            return Ok(false);
        }
        let any_side_effect_done = plan
            .steps
            .iter()
            .any(|s| s.status == StepStatus::Done && matches!(s.effect, Effect::LocalWrite | Effect::Send));
        if any_side_effect_done {
            return Ok(false);
        }
        let active_bot = self.infer_active_bot_id(&req.prompt, &[]);
        let (mem_section, _) =
            self.load_prompt_memory(&req.user_id, Some(&active_bot), &req.prompt)?;
        let extra_fams = ["files", "extract", "company"];
        let has_bots = !eligible_delegation_bots(&self.personas).is_empty();
        let catalogue = loop_tool_catalogue(&req.prompt, &[], &self.recipes, &extra_fams, has_bots);
        let tools = native_loop_tool_definitions(&catalogue, &[], &self.recipes);
        let fallback_note = format!(
            "Prior fixed recipe could not finish step '{failed_tool}': {failed_err}. Use available tools directly to answer or complete the user's request cleanly, including any fallback described by the user."
        );
        state.remaining.clear();
        let mut loop_state = self.build_native_loop_state(
            &active_bot,
            &mem_section,
            &schema_ctx.handles,
            &req.prompt,
            tools,
            Some(&fallback_note),
        );
        loop_state.last_failure = Some(failed_err.to_owned());
        *native_loop = Some(loop_state);
        let _ = self.store.update_run_route(run_id, "planner", None);
        self.emit_thinking(
            run_id,
            "plan",
            "fallback",
            "Recipe step could not complete cleanly; continuing in direct tool loop.",
        );
        Ok(true)
    }

    async fn handle_cancelled(
        &self,
        run_id: &str,
        req: &StartRun,
        plan: &Plan,
        state: &RunState,
        started_at: Instant,
    ) -> RingResult<()> {
        self.record_audit(
            run_id,
            &req.user_id,
            &req.client,
            "ring_run_cancelled",
            json!({}),
        )?;
        self.cancel_queued_sends_for_run(run_id, &req.user_id, &req.client, "run_cancelled")?;
        let plan_json = serde_json::to_string(plan)
            .map_err(|e| RingError::internal(format!("failed serializing plan: {e}")))?;
        let state_json = serde_json::to_string(state)
            .map_err(|e| RingError::internal(format!("failed serializing state: {e}")))?;
        self.store.update_run_plan_and_state(
            run_id,
            RunStatus::Cancelled,
            Some(&plan_json),
            &state_json,
        )?;
        self.finish_done(
            run_id,
            req,
            DoneStatus::Cancelled,
            "Run cancelled.",
            state.remaining.clone(),
            state,
            Some(plan),
            started_at,
        )
        .await
    }

    #[allow(clippy::too_many_arguments)]
    async fn execute_email_send_with_delay(
        &self,
        run_id: &str,
        req: &StartRun,
        step_id: &str,
        draft_id: &str,
        edits: Option<&crate::ring::types::EmailEdits>,
        facts: &BTreeMap<String, String>,
        evidence: &str,
        cancel: &CancelSignal,
    ) -> RingResult<EmailSendOutcome> {
        let transport = self
            .mail_transport
            .as_deref()
            .ok_or_else(|| RingError::new("mail_unavailable", "mail transport is unavailable"))?;

        let mut draft = self
            .store
            .get_draft(draft_id)?
            .ok_or_else(|| RingError::invalid_input(format!("unknown draft '{draft_id}'")))?;

        if let Some(ed) = edits {
            match recheck_and_prepare_edited_draft(&draft, ed, facts, evidence) {
                Ok((new_subj, new_body, verifier, recheck)) => {
                    self.emit_persisted(
                        run_id,
                        "verifier",
                        json!({
                            "run_id": run_id,
                            "step_id": step_id,
                            "ok": verifier.ok,
                            "unsupported": verifier.unsupported,
                        }),
                    )?;
                    if !recheck.ok {
                        self.store.update_draft_content_and_status(
                            draft_id,
                            &new_subj,
                            &new_body,
                            DraftStatus::Blocked,
                        )?;
                        self.record_audit(
                            run_id,
                            &req.user_id,
                            &req.client,
                            "ring_policy_denied",
                            json!({
                                "step_id": step_id,
                                "tool": "email_send",
                                "rule": "edited_mail_blocked",
                                "detail": recheck.violations.join(", "),
                            }),
                        )?;
                        return Err(RingError::new(
                            "mail_policy",
                            format!("edited email blocked: {}", recheck.violations.join(", ")),
                        ));
                    }
                    self.store.update_draft_content_and_status(
                        draft_id,
                        &new_subj,
                        &new_body,
                        DraftStatus::Draft,
                    )?;
                    draft.subject = new_subj;
                    draft.body = new_body;
                }
                Err(e) => {
                    self.store.update_draft_content_and_status(
                        draft_id,
                        &draft.subject,
                        &draft.body,
                        DraftStatus::Blocked,
                    )?;
                    self.record_audit(
                        run_id,
                        &req.user_id,
                        &req.client,
                        "ring_policy_denied",
                        json!({
                            "step_id": step_id,
                            "tool": "email_send",
                            "rule": "edited_mail_blocked",
                            "detail": e.message,
                        }),
                    )?;
                    return Err(RingError::new("mail_policy", e.message));
                }
            }
        }

        let delay_secs = self.mail_config.send_delay_secs;
        let send_after = (Utc::now() + ChronoDuration::seconds(delay_secs as i64))
            .to_rfc3339_opts(chrono::SecondsFormat::Secs, true);
        let journal_id = JournalId::new().0;
        let label = format!("Send email: {}", draft.subject);
        let created_at = now_utc_rfc3339();
        let body_sha256 = hex::encode(Sha256::digest(draft.body.as_bytes()));
        let att_audit: Vec<Value> = draft
            .attachments
            .iter()
            .map(|a| json!({ "name": a.name, "size": a.size, "sha256": a.sha256 }))
            .collect();

        // Fail-closed audit before queuing (SECURITY S4 #13).
        self.record_audit(
            run_id,
            &req.user_id,
            &req.client,
            "ring_mail_queued",
            json!({
                "draft_id": draft_id,
                "to": draft.to,
                "cc": draft.cc,
                "subject": draft.subject,
                "body_sha256": body_sha256,
                "attachments": att_audit,
                "send_after": send_after,
            }),
        )?;

        self.store.insert_pending_journal(
            &JournalRow {
                journal_id: journal_id.clone(),
                run_id: run_id.to_owned(),
                step_id: step_id.to_owned(),
                user_id: req.user_id.to_owned(),
                kind: JournalKind::Email,
                label: label.clone(),
                status: JournalStatus::Applied,
                created_at,
                undone_at: None,
            },
            &[],
        )?;
        self.store.mark_draft_queued(draft_id, &send_after)?;

        let notify = Arc::new(Notify::new());
        let cancelled_reason = Arc::new(Mutex::new(None));
        if let Ok(mut guard) = self.queued_sends.lock() {
            guard.insert(
                journal_id.clone(),
                QueuedSendHandle {
                    run_id: run_id.to_owned(),
                    draft_id: draft_id.to_owned(),
                    notify: Arc::clone(&notify),
                    cancelled_reason: Arc::clone(&cancelled_reason),
                },
            );
        }

        self.emit_persisted(
            run_id,
            "undo_available",
            json!({
                "run_id": run_id,
                "journal_id": journal_id,
                "kind": "email",
                "label": label,
                "op_count": 1,
                "expires_at": send_after,
            }),
        )?;

        if delay_secs > 0 && !cancel.is_cancelled() {
            tokio::select! {
                _ = tokio::time::sleep(Duration::from_secs(delay_secs)) => {}
                _ = notify.notified() => {}
                _ = cancel.wait_cancelled() => {}
            }
        }

        if let Ok(mut guard) = self.queued_sends.lock() {
            guard.remove(&journal_id);
        }

        let reason = cancelled_reason.lock().ok().and_then(|g| g.clone());
        if reason.as_deref() == Some("user_undo") {
            return Ok(EmailSendOutcome::UserUndone);
        }
        if reason.as_deref() == Some("run_cancelled") || cancel.is_cancelled() {
            self.cancel_queued_sends_for_run(run_id, &req.user_id, &req.client, "run_cancelled")?;
            return Ok(EmailSendOutcome::RunCancelled);
        }

        // Re-check & claim DB status atomically (`queued` -> `sending`) so concurrent
        // undo/cancel can never falsely mark an in-flight SMTP send as `cancelled`.
        if !self.store.transition_queued_draft_to_sending(draft_id)? {
            return Ok(EmailSendOutcome::UserUndone);
        }

        // Post-delay re-verification (TOCTOU): account may have been disabled
        // or rebound during the send delay, and recipient domains are
        // re-checked against current policy before anything is sent.
        let fail_queued_send = |this: &Self, err: RingError| -> RingResult<EmailSendOutcome> {
            let _ = this.store.mark_draft_failed(draft_id);
            let _ = this
                .store
                .finalize_journal_status(&journal_id, JournalStatus::Expired, None);
            let code = if err.code == "policy_denied" {
                "mail_policy"
            } else {
                err.code
            };
            Err(RingError::new(code, err.message))
        };
        if let Some(ref resolver) = self.caller_resolver {
            if resolver.resolve_caller(&draft.user_id).is_none() {
                return fail_queued_send(
                    self,
                    RingError::new(
                        "mail_policy",
                        format!(
                            "sender '{}' is disabled or unknown (post-delay re-check)",
                            draft.user_id
                        ),
                    ),
                );
            }
        }
        let derived_from = match self.store.derive_from_address(
            &draft.user_id,
            None,
            &self.mail_config.from_address,
        ) {
            Ok(f) => f,
            Err(e) => return fail_queued_send(self, e),
        };
        let domain_violation = draft
            .to
            .iter()
            .chain(draft.cc.iter())
            .any(|raw| {
                let domain = raw.rsplit('@').next().unwrap_or("").trim().to_ascii_lowercase();
                !self
                    .mail_config
                    .allowed_recipient_domains
                    .iter()
                    .any(|d| d.trim().eq_ignore_ascii_case(&domain))
            });
        if domain_violation {
            return fail_queued_send(
                self,
                RingError::new(
                    "mail_policy",
                    "recipient domain is not allowed (post-delay re-check)",
                ),
            );
        }

        let outgoing = OutgoingMail {
            from: derived_from,
            to: draft.to.clone(),
            cc: draft.cc.clone(),
            subject: draft.subject.clone(),
            body: draft.body.clone(),
            attachments: draft.attachments.clone(),
            in_reply_to: draft.in_reply_to.clone(),
        };

        let mail_caller = MailCaller::new(&req.user_id, false);
        let send_res = match self.verify_draft_attachments_before_send(&draft) {
            Ok(()) => transport.send(&mail_caller, &outgoing).await,
            Err(e) => Err(e),
        };

        match send_res {
            Ok(message_id) => {
                let sent_at = now_utc_rfc3339();
                self.store
                    .mark_draft_sent(draft_id, &sent_at, &message_id)?;
                self.store
                    .finalize_journal_status(&journal_id, JournalStatus::Expired, None)?;
                self.record_audit(
                    run_id,
                    &req.user_id,
                    &req.client,
                    "ring_mail_sent",
                    json!({
                        "draft_id": draft_id,
                        "message_id": message_id,
                        "smtp_host": transport.smtp_host(),
                    }),
                )?;
                Ok(EmailSendOutcome::Sent(json!({
                    "ok": true,
                    "draft": draft_id,
                    "status": "sent",
                    "message_id": message_id,
                    "to": draft.to,
                })))
            }
            Err(e) => {
                let _ = self.store.mark_draft_failed(draft_id);
                let _ =
                    self.store
                        .finalize_journal_status(&journal_id, JournalStatus::Expired, None);
                let code = if e.code == "mail_policy" || e.code == "mail_unavailable" {
                    e.code
                } else {
                    "mail_send_failed"
                };
                Err(RingError::new(code, e.message))
            }
        }
    }

    fn verify_draft_attachments_before_send(&self, draft: &DraftRow) -> RingResult<()> {
        for att in &draft.attachments {
            let ext = Path::new(&att.name)
                .extension()
                .and_then(|s| s.to_str())
                .map(|s| s.to_ascii_lowercase())
                .unwrap_or_default();
            if !ALLOWED_ATTACHMENT_EXTENSIONS.contains(&ext.as_str()) {
                return Err(RingError::new(
                    "mail_policy",
                    format!("attachment '{}' has disallowed extension", att.name),
                ));
            }
            if let Some(art_id) = att.source.strip_prefix("artifact:/") {
                let registry = self.artifacts.as_deref().ok_or_else(|| {
                    RingError::new(
                        "mail_send_failed",
                        "artifact registry unavailable for attachment verification",
                    )
                })?;
                let loaded = registry
                    .get_bytes(art_id)
                    .map_err(|e| match e {
                        SovereignError::PolicyDenied(msg) => RingError::new("mail_policy", msg),
                        other => RingError::new("mail_send_failed", other.to_string()),
                    })?
                    .ok_or_else(|| {
                        RingError::new(
                            "mail_policy",
                            format!("artifact attachment '{}' is no longer active", att.name),
                        )
                    })?;
                let rel = loaded
                    .metadata
                    .path
                    .strip_prefix("artifacts/")
                    .unwrap_or(loaded.metadata.path.as_str());
                let expected_path = registry.artifacts_dir().join(rel);
                if Path::new(&att.abs_path) != expected_path {
                    return Err(RingError::new(
                        "mail_policy",
                        format!(
                            "attachment '{}' path escaped artifact confinement",
                            att.name
                        ),
                    ));
                }
                let bytes = verify_and_read_attachment_bytes(att)?;
                if bytes.len() != loaded.bytes.len() || bytes != loaded.bytes {
                    return Err(RingError::new(
                        "mail_policy",
                        format!("artifact attachment '{}' content mismatch", att.name),
                    ));
                }
            } else {
                let vp = self
                    .roots
                    .parse(&att.source)
                    .map_err(|e| RingError::new("mail_policy", e.message))?;
                let resolved = self.roots.resolve_read(&vp).map_err(|e| {
                    if e.code == "not_found" {
                        RingError::new("mail_send_failed", e.message)
                    } else {
                        RingError::new("mail_policy", e.message)
                    }
                })?;
                if resolved != Path::new(&att.abs_path) {
                    return Err(RingError::new(
                        "mail_policy",
                        format!("attachment '{}' path mismatch", att.name),
                    ));
                }
                let _ = verify_and_read_attachment_bytes(att)?;
            }
        }
        Ok(())
    }

    fn emit_thread_files_event(
        &self,
        run_id: &str,
        user_id: &str,
        thread_id: &str,
    ) -> RingResult<()> {
        let Ok(docs) = self.store.list_thread_docs(user_id, thread_id) else {
            return Ok(());
        };
        if docs.is_empty() {
            return Ok(());
        }
        let mut seen = HashSet::new();
        let mut files = Vec::new();
        for d in docs {
            if !seen.insert(format!("{}:{}", d.role, d.vpath)) {
                continue;
            }
            files.push(json!({
                "doc_handle": d.doc_handle,
                "vpath": d.vpath,
                "name": d.name,
                "kind": d.kind,
                "role": d.role,
                "sha256": d.sha256,
                "char_count": d.char_count,
                "created_at": d.created_at,
            }));
        }
        self.emit_persisted(
            run_id,
            "thread_files",
            json!({
                "run_id": run_id,
                "thread_id": thread_id,
                "files": files,
            }),
        )?;
        Ok(())
    }

    /// Fix2/P2: plain-English top-level summary for partial runs.
    ///
    /// Machine diagnostics (`cannot_do` titles, backend error strings such as
    /// `root 'artifact' is not available`) stay in `step_result.error` and the
    /// `remaining` list; the user-facing chat summary names only coarse outcome
    /// counts so raw tool jargon never leaks into the reply.
    pub fn partial_run_summary(
        completed_steps: usize,
        total_steps: usize,
        pending_details: &[String],
    ) -> String {
        if pending_details.len() == 1 {
            let msg = pending_details[0].trim();
            let has_raw_diag = msg.contains("root '")
                || msg.contains("artifact:/")
                || msg.contains("ask_agent")
                || msg.contains("os error")
                || msg.contains("extract_unsupported")
                || msg.contains("invalid_input")
                || msg.contains("model_output_invalid")
                || msg.contains("cannot_do");
            if !msg.is_empty() && !has_raw_diag {
                return msg.to_owned();
            }
        }
        if total_steps == 0 || completed_steps >= total_steps {
            return "Finished partially.".to_owned();
        }
        format!("Finished partially: {completed_steps} of {total_steps} steps completed. See step details for what did not finish.")
    }

    #[allow(clippy::too_many_arguments)]
    #[allow(clippy::too_many_arguments)]
    async fn finish_done(
        &self,
        run_id: &str,
        req: &StartRun,
        done_status: DoneStatus,
        summary: &str,
        remaining: Vec<String>,
        state: &RunState,
        plan_opt: Option<&Plan>,
        started_at: Instant,
    ) -> RingResult<()> {
        self.finish_done_with_bot(
            run_id,
            req,
            done_status,
            summary,
            remaining,
            state,
            plan_opt,
            started_at,
            None,
        )
        .await
    }

    #[allow(clippy::too_many_arguments)]
    async fn finish_done_with_bot(
        &self,
        run_id: &str,
        req: &StartRun,
        done_status: DoneStatus,
        summary: &str,
        remaining: Vec<String>,
        state: &RunState,
        plan_opt: Option<&Plan>,
        started_at: Instant,
        bot_id_override: Option<&str>,
    ) -> RingResult<()> {
        let run_status = match done_status {
            DoneStatus::Completed => RunStatus::Completed,
            DoneStatus::Partial => RunStatus::Partial,
            DoneStatus::Failed => RunStatus::Failed,
            DoneStatus::Cancelled => RunStatus::Cancelled,
        };
        let skipped_note = self
            .store
            .list_events_after(run_id, 0)
            .ok()
            .and_then(|evs| {
                evs.into_iter()
                    .filter(|e| e.event == "thinking")
                    .find_map(|e| {
                        let d = &e.data;
                        if d.get("step_id").and_then(Value::as_str) != Some("route") {
                            return None;
                        }
                        let t = d.get("text").and_then(Value::as_str)?;
                        t.starts_with("Note: only two coworkers can reply at once")
                            .then(|| t.to_owned())
                    })
            });
        let summary_owned;
        let summary = if let Some(note) = skipped_note {
            if summary.contains(&note) {
                summary
            } else {
                summary_owned = format!("{summary}\n\n{note}");
                summary_owned.as_str()
            }
        } else {
            summary
        };
        let duration_ms = started_at.elapsed().as_millis() as u64;
        let run_meta = self.store.get_run(run_id)?;
        let thread_id = run_meta.as_ref().and_then(|r| r.thread_id.clone());
        let turn_index = run_meta.as_ref().map(|r| r.turn_index).unwrap_or(0);
        let thinking_summary = {
            let mut parts = Vec::new();
            for (sid, out) in &state.step_outputs {
                if let Some(s) = out.get("summary").and_then(Value::as_str) {
                    parts.push(format!("{sid}: {}", redact_string_capped(s, 72)));
                }
            }
            if parts.is_empty() {
                redact_string_capped(summary, 240)
            } else {
                redact_string_capped(&parts.join("; "), 400)
            }
        };
        let _ = self
            .store
            .update_run_thinking_summary(run_id, &thinking_summary);

        let primary_bot_id = bot_id_override
            .filter(|s| !s.trim().is_empty())
            .map(str::to_owned)
            .or_else(|| {
                plan_opt.and_then(|p| {
                    p.steps
                        .iter()
                        .rev()
                        .find(|s| s.agent != "lead" && !s.agent.is_empty())
                        .map(|s| s.agent.clone())
                })
            })
            .unwrap_or_else(|| "lead".to_owned());

        let audit_seq = self.record_audit(
            run_id,
            &req.user_id,
            &req.client,
            "ring_run_finished",
            json!({
                "status": done_status,
                "steps_done": state.step_outputs.len(),
                "steps_total": state.step_outputs.len() + remaining.len(),
                "model_used": state.model_used,
                "duration_ms": duration_ms,
                "thread_id": &thread_id,
                "turn_index": turn_index,
                "usage": {
                    "prompt_tokens": state.prompt_tokens,
                    "completion_tokens": state.completion_tokens,
                },
            }),
        )?;

        let plan_json = plan_opt
            .map(serde_json::to_string)
            .transpose()
            .map_err(|e| RingError::internal(format!("failed serializing final plan: {e}")))?;
        let state_json = serde_json::to_string(state)
            .map_err(|e| RingError::internal(format!("failed serializing final state: {e}")))?;
        self.store.update_run_plan_and_state(
            run_id,
            run_status,
            plan_json.as_deref(),
            &state_json,
        )?;
        self.store.update_run_status(
            run_id,
            run_status,
            Some(summary),
            Some(&now_utc_rfc3339()),
        )?;
        let _ = self.store.deactivate_pending_cards_for_run(run_id);

        let citations = collect_reply_citations(state);
        self.emit_persisted(
            run_id,
            "reply",
            json!({
                "run_id": run_id,
                "thread_id": &thread_id,
                "bot_id": &primary_bot_id,
                "text_md": summary,
                "citations": citations,
            }),
        )?;

        let activity_steps: Vec<Value> = plan_opt
            .map(|p| {
                p.steps
                    .iter()
                    .filter(|s| {
                        !matches!(
                            s.status,
                            StepStatus::Pending | StepStatus::Skipped | StepStatus::SkippedDryRun
                        )
                    })
                    .map(|s| {
                        let label = clean_activity_step_label(&s.title, &s.tool);
                        json!({
                            "step_id": s.id,
                            "label": label,
                            "ok": s.status == StepStatus::Done,
                            "agent": s.agent,
                        })
                    })
                    .collect()
            })
            .unwrap_or_default();
        let tools_used = state.step_outputs.len().max(activity_steps.len());
        self.emit_persisted(
            run_id,
            "activity_summary",
            json!({
                "run_id": run_id,
                "duration_ms": duration_ms,
                "steps": activity_steps,
                "tools_used": tools_used,
                "on_device": true,
            }),
        )?;

        self.emit_persisted(
            run_id,
            "done",
            json!({
                "run_id": run_id,
                "status": done_status,
                "summary": summary,
                "model_used": state.model_used,
                "audit_seq": audit_seq,
                "remaining": remaining,
                "undo": state.undo_journals,
                "duration_ms": duration_ms,
                "model_calls": state.model_calls,
                "thread_id": &thread_id,
                "turn_index": turn_index,
                "usage": {
                    "prompt_tokens": state.prompt_tokens,
                    "completion_tokens": state.completion_tokens,
                },
            }),
        )?;

        // S3: Run post-run checkpoint and memory capture strictly OFF the critical path after `done`.
        if let Some(tid) = thread_id {
            if tokio::runtime::Handle::try_current().is_ok() {
                let store = Arc::clone(&self.store);
                let llm = self
                    .llm
                    .as_background_llm()
                    .unwrap_or_else(|| Arc::clone(&self.llm));
                let user_id = req.user_id.clone();
                let run_id_own = run_id.to_owned();
                let prompt_own = req.prompt.clone();
                let summary_own = summary.to_owned();
                let completed = done_status == DoneStatus::Completed;
                let state_own = state.clone();
                let cap_chars = self.coworker_cap_for_bot(Some(&primary_bot_id));
                let handle = tokio::spawn(async move {
                    let _ = compact_and_flush_thread_parts(
                        &store,
                        llm.as_ref(),
                        &tid,
                        &user_id,
                        &run_id_own,
                        &prompt_own,
                        &summary_own,
                        completed,
                        &state_own,
                    )
                    .await;
                    if completed {
                        let _ = maybe_capture_thread_memory_parts(
                            &store,
                            llm.as_ref(),
                            None,
                            &user_id,
                            &tid,
                            Some(&primary_bot_id),
                            0,
                            false,
                            cap_chars,
                            Some((&run_id_own, &prompt_own, &summary_own, &state_own)),
                        )
                        .await;
                    }
                });
                if let Ok(mut guard) = self.post_run_tasks.lock() {
                    guard.retain(|h| !h.is_finished());
                    guard.push(handle);
                }
            }
        }

        Ok(())
    }

    fn register_child_artifact_handle(
        registry: &crate::artifacts::ArtifactRegistry,
        art_id: &str,
        ctx: &mut SchemaCtx,
        fail_if_missing: bool,
    ) -> RingResult<()> {
        let art_vpath = VPath::from_parts("artifact", art_id)?;
        if ctx.handles.values().any(|rec| rec.path == art_vpath) {
            return Ok(());
        }
        let Some(loaded) = registry.get_bytes(art_id).map_err(RingError::from)? else {
            if fail_if_missing {
                return Err(RingError::invalid_input(format!(
                    "unknown child input artifact 'artifact:/{art_id}'"
                )));
            }
            return Ok(());
        };
        let name = Path::new(&loaded.metadata.path)
            .file_name()
            .and_then(|s| s.to_str())
            .filter(|s| !s.is_empty())
            .unwrap_or(art_id)
            .to_owned();
        let h = format!("f{}", ctx.next_handle);
        ctx.next_handle += 1;
        ctx.handles.insert(
            h.clone(),
            FileRecord {
                h,
                path: art_vpath,
                name: name.clone(),
                ext: crate::ring::extract::file_ext_lower(&name),
                size: loaded.bytes.len() as u64,
                modified: String::new(),
                is_dir: false,
            },
        );
        Ok(())
    }

    #[allow(clippy::too_many_arguments)]
    pub async fn execute_ask_agent_tool(
        &self,
        run_id: &str,
        req: &StartRun,
        parent_step_id: &str,
        args: &Value,
        parent_agent_path: &[String],
        depth: usize,
        parent_state: &mut RunState,
        parent_pins: &PlanPins,
        parent_schema_ctx: &mut SchemaCtx,
        cancel: &CancelSignal,
    ) -> RingResult<PreviewOutcome> {
        let bot_id = args
            .get("bot_id")
            .and_then(|v| v.as_str())
            .ok_or_else(|| RingError::invalid_input("ask_agent requires 'bot_id'"))?;
        let task = args
            .get("task")
            .and_then(|v| v.as_str())
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .ok_or_else(|| RingError::invalid_input("ask_agent requires non-empty 'task'"))?;
        // Fix2/P2: reject planner/filler echoes of the tool name; a child run
        // with `Task: ask_agent` can only produce confusing follow-on errors.
        if task_is_tool_echo(task, "ask_agent") {
            return Err(RingError::invalid_input(
                "ask_agent requires a task describing the delegated work, not the tool name",
            ));
        }
        let inputs: Vec<String> = args
            .get("inputs")
            .and_then(|v| v.as_array())
            .map(|arr| {
                arr.iter()
                    .filter_map(|v| v.as_str().map(str::to_owned))
                    .collect()
            })
            .unwrap_or_default();

        let (report, delegation_id) = self
            .run_delegated_child(
                run_id,
                req,
                parent_step_id,
                bot_id,
                task,
                &inputs,
                parent_agent_path,
                depth,
                parent_state,
                parent_pins,
                parent_schema_ctx,
                cancel,
            )
            .await?;

        for (k, v) in &report.facts {
            parent_state.facts.insert(k.clone(), v.clone());
        }
        let report_val = serde_json::to_value(&report)
            .map_err(|e| RingError::internal(format!("serialize agent report: {e}")))?;

        Ok(PreviewOutcome::Result {
            value: report_val,
            taint_added: vec![Taint {
                level: TaintLevel::Content,
                source: TaintSource::Agent,
                source_ref: format!("{bot_id}:{delegation_id}"),
                step_id: parent_step_id.to_owned(),
            }],
        })
    }

    #[allow(clippy::too_many_arguments)]
    fn run_delegated_child<'a>(
        &'a self,
        run_id: &'a str,
        req: &'a StartRun,
        parent_step_id: &'a str,
        bot_id: &'a str,
        task: &'a str,
        inputs: &'a [String],
        parent_agent_path: &'a [String],
        depth: usize,
        parent_state: &'a mut RunState,
        parent_pins: &'a PlanPins,
        parent_schema_ctx: &'a mut SchemaCtx,
        cancel: &'a CancelSignal,
    ) -> DelegationFuture<'a> {
        Box::pin(async move {
            if depth > self.config.max_delegation_depth {
                let msg = format!(
                    "delegation depth {depth} exceeds max {}",
                    self.config.max_delegation_depth
                );
                self.record_audit(
                    run_id,
                    &req.user_id,
                    &req.client,
                    "ring_policy_denied",
                    json!({
                        "step_id": parent_step_id,
                        "tool": "ask_agent",
                        "rule": "delegation_depth",
                        "detail": &msg,
                    }),
                )?;
                return Err(RingError::new("delegation_depth", msg));
            }
            if parent_agent_path.iter().any(|ancestor| ancestor == bot_id) {
                let msg = format!(
                    "bot '{bot_id}' cannot delegate to itself or an ancestor in [{}]",
                    parent_agent_path.join(" -> ")
                );
                self.record_audit(
                    run_id,
                    &req.user_id,
                    &req.client,
                    "ring_policy_denied",
                    json!({
                        "step_id": parent_step_id,
                        "tool": "ask_agent",
                        "rule": "delegation_cycle",
                        "detail": &msg,
                    }),
                )?;
                return Err(RingError::policy_denied(msg));
            }
            if parent_state.delegations_count >= MAX_DELEGATIONS_PER_RUN {
                let msg =
                    format!("maximum of {MAX_DELEGATIONS_PER_RUN} ask_agent calls per run reached");
                self.record_audit(
                    run_id,
                    &req.user_id,
                    &req.client,
                    "ring_policy_denied",
                    json!({
                        "step_id": parent_step_id,
                        "tool": "ask_agent",
                        "rule": "delegation_fanout",
                        "detail": &msg,
                    }),
                )?;
                return Err(RingError::policy_denied(msg));
            }
            let persona = self
                .personas
                .iter()
                .find(|p| p.id == bot_id && p.id != "lead")
                .cloned()
                .ok_or_else(|| {
                    RingError::new(
                        "unknown_bot",
                        format!("bot '{bot_id}' is not configured for delegation"),
                    )
                })?;

            parent_state.delegations_count += 1;
            let delegation_id = DelegationId::new().0;
            let mut child_agent_path = parent_agent_path.to_vec();
            child_agent_path.push(bot_id.to_owned());

            self.emit_persisted(
                run_id,
                "delegation",
                json!({
                    "run_id": run_id,
                    "delegation_id": delegation_id,
                    "parent_step_id": parent_step_id,
                    "agent_path": child_agent_path,
                    "bot_id": bot_id,
                    "task": task,
                    "status": "started",
                    "depth": depth,
                    "tokens_used": 0,
                    "report": Value::Null,
                }),
            )?;

            let catalogue = child_tool_catalogue(&persona, depth, self.config.max_delegation_depth);
            let mut child_schema_ctx = SchemaCtx {
                handles: BTreeMap::new(),
                next_handle: parent_schema_ctx.next_handle,
                from_model_fill: false,
                messages: BTreeMap::new(),
                next_msg_handle: 1,
                contacts: BTreeMap::new(),
                next_contact_handle: 1,
                drafts: Vec::new(),
                allowed_bots: eligible_delegation_bots(&self.personas),
                tables: parent_schema_ctx.tables.clone(),
                next_table: parent_schema_ctx.next_table,
                available_roots: self.roots.available_names(),
                roots: Some(Arc::clone(&self.roots)),
            };
            let non_empty_inputs: Vec<&String> = inputs
                .iter()
                .filter(|s| !s.trim().is_empty())
                .collect();
            if non_empty_inputs.is_empty() {
                // Inherit parent handles (respecting source_root pins) and run artifacts
                // when delegation omits inputs or passes only blank paths.
                for (h, rec) in &parent_schema_ctx.handles {
                    if !parent_pins.source_root.is_empty()
                        && !parent_pins
                            .source_root
                            .iter()
                            .any(|p| vpath_matches_pin(&rec.path, p))
                    {
                        continue;
                    }
                    child_schema_ctx.handles.insert(h.clone(), rec.clone());
                }
                if let Some(registry) = self.artifacts.as_deref() {
                    for raw_art in &parent_state.run_artifacts {
                        let art_id = raw_art.strip_prefix("artifact:/").unwrap_or(raw_art).trim();
                        if !art_id.is_empty() {
                            Self::register_child_artifact_handle(
                                registry,
                                art_id,
                                &mut child_schema_ctx,
                                false,
                            )?;
                        }
                    }
                }
            } else {
                for raw_inp in non_empty_inputs {
                    let extracted_inp = extract_artifact_or_doc_ref(raw_inp);
                    let inp_owned = extracted_inp.unwrap_or_else(|| raw_inp.trim().to_owned());
                    let inp = &inp_owned;
                    if let Some(rec) = parent_schema_ctx.handles.get(inp).or_else(|| {
                        let norm = inp
                            .strip_prefix("artifacts:/")
                            .or_else(|| inp.strip_prefix("artifacts/"))
                            .unwrap_or(inp.as_str())
                            .trim_start_matches('/');
                        let norm_lower = norm.to_ascii_lowercase();
                        let norm_stem = norm_lower.rsplit_once('.').map(|(s, _)| s).unwrap_or(&norm_lower);
                        let norm_ext = norm_lower.rsplit_once('.').map(|(_, e)| e);
                        let artifact_handles: Vec<&FileRecord> = parent_schema_ctx
                            .handles
                            .values()
                            .filter(|rec| rec.path.root() == "artifact")
                            .collect();
                        artifact_handles
                            .iter()
                            .copied()
                            .find(|rec| {
                                rec.path.as_str() == inp.as_str()
                                    || rec.name == norm
                                    || rec.name.eq_ignore_ascii_case(norm)
                                    || (!norm_stem.is_empty()
                                        && rec.name.to_ascii_lowercase().starts_with(norm_stem))
                            })
                            .or_else(|| {
                                if artifact_handles.len() == 1 {
                                    let only = artifact_handles[0];
                                    if norm_ext.is_none() || Some(only.ext.as_str()) == norm_ext {
                                        return Some(only);
                                    }
                                }
                                None
                            })
                    }) {
                        let rec = rec.clone();
                        if !parent_pins.source_root.is_empty()
                            && !parent_pins
                                .source_root
                                .iter()
                                .any(|p| vpath_matches_pin(&rec.path, p))
                        {
                            return Err(RingError::pin_violation(format!(
                                "child input '{}' ({}) is outside pinned source_root",
                                inp, rec.path
                            )));
                        }
                        child_schema_ctx.handles.insert(rec.h.clone(), rec);
                    } else if let Some(art_id) = inp.strip_prefix("artifact:/") {
                        let art_id = art_id.trim();
                        if art_id.is_empty() {
                            return Err(RingError::invalid_input(format!(
                                "invalid child input '{raw_inp}'"
                            )));
                        }
                        if !parent_state
                            .run_artifacts
                            .iter()
                            .any(|a| a == art_id || a == inp)
                        {
                            return Err(RingError::invalid_input(format!(
                                "child input '{raw_inp}' is not a known run artifact"
                            )));
                        }
                        let registry = self.artifacts.as_deref().ok_or_else(|| {
                            RingError::invalid_input(format!(
                                "artifact registry unavailable for child input '{raw_inp}'"
                            ))
                        })?;
                        Self::register_child_artifact_handle(
                            registry,
                            art_id,
                            &mut child_schema_ctx,
                            true,
                        )?;
                    } else if let Some(rel) = inp
                        .strip_prefix("artifacts:/")
                        .or_else(|| inp.strip_prefix("artifacts/"))
                    {
                        let rel = rel.trim().trim_start_matches('/');
                        let norm_stem = rel
                            .rsplit_once('.')
                            .map(|(s, _)| s)
                            .unwrap_or(rel)
                            .to_ascii_lowercase();
                        let norm_ext = rel
                            .rsplit_once('.')
                            .map(|(_, e)| e.to_ascii_lowercase());
                        let mut matched_id: Option<String> = None;
                        if let Some(registry) = self.artifacts.as_deref() {
                            for raw_art in &parent_state.run_artifacts {
                                let art_id = raw_art.strip_prefix("artifact:/").unwrap_or(raw_art).trim();
                                if let Ok(Some(meta)) = registry.get_bytes(art_id) {
                                    let stored = std::path::Path::new(&meta.metadata.path)
                                        .file_name()
                                        .and_then(|s| s.to_str())
                                        .unwrap_or("")
                                        .to_ascii_lowercase();
                                    let ext_ok = norm_ext
                                        .as_deref()
                                        .is_none_or(|e| stored.ends_with(&format!(".{e}")));
                                    if stored == rel.to_ascii_lowercase()
                                        || (!norm_stem.is_empty() && stored.starts_with(&norm_stem) && ext_ok)
                                    {
                                        matched_id = Some(art_id.to_owned());
                                        break;
                                    }
                                }
                            }
                            if matched_id.is_none() && parent_state.run_artifacts.len() == 1 {
                                let raw_art = &parent_state.run_artifacts[0];
                                matched_id = Some(raw_art.strip_prefix("artifact:/").unwrap_or(raw_art).trim().to_owned());
                            }
                            if let Some(art_id) = matched_id {
                                Self::register_child_artifact_handle(
                                    registry,
                                    &art_id,
                                    &mut child_schema_ctx,
                                    false,
                                )?;
                            } else {
                                return Err(RingError::invalid_input(format!(
                                    "child input '{raw_inp}' is not a known run artifact"
                                )));
                            }
                        } else {
                            return Err(RingError::invalid_input(format!(
                                "artifact registry unavailable for child input '{raw_inp}'"
                            )));
                        }
                    } else if let Ok(vp) = self.roots.parse(inp) {
                        if !parent_pins.source_root.is_empty()
                            && !parent_pins
                                .source_root
                                .iter()
                                .any(|p| vpath_matches_pin(&vp, p))
                        {
                            return Err(RingError::pin_violation(format!(
                                "child input '{vp}' is outside pinned source_root"
                            )));
                        }
                        if let Ok(Some(meta)) = self.host.stat(&vp).await {
                            let h = format!("f{}", child_schema_ctx.next_handle);
                            child_schema_ctx.next_handle += 1;
                            child_schema_ctx.handles.insert(
                                h.clone(),
                                FileRecord {
                                    h,
                                    path: meta.path,
                                    name: meta.name,
                                    ext: meta.ext,
                                    size: meta.size,
                                    modified: meta.modified,
                                    is_dir: meta.is_dir,
                                },
                            );
                        }
                    } else {
                        // Fix2/P2: fail loudly instead of silently omitting the
                        // input and echoing a pseudo-path into prompt text.
                        return Err(RingError::invalid_input(format!(
                            "child input '{raw_inp}' is not a known file handle, virtual path, or run artifact"
                        )));
                    }
                }
            }

            let mut inputs_summary = String::new();
            for (h, rec) in &child_schema_ctx.handles {
                inputs_summary.push_str(&format!("  {h}: {} ({})\n", rec.name, rec.path));
            }
            if !parent_schema_ctx.tables.is_empty() {
                inputs_summary.push_str("Parent tables:\n");
                for (th, tbl) in &parent_schema_ctx.tables {
                    inputs_summary.push_str(&format!(
                        "  table {th}: {} ({} rows, headers: {})\n",
                        tbl.name,
                        tbl.rows.len(),
                        tbl.headers.join(", ")
                    ));
                }
            }
            if !parent_state.facts.is_empty() {
                inputs_summary.push_str("Parent verified facts:\n");
                for (fk, fv) in &parent_state.facts {
                    inputs_summary.push_str(&format!("  fact {fk} = {fv}\n"));
                }
            }
            if inputs_summary.is_empty() && !inputs.is_empty() {
                inputs_summary = format!("inputs: {}", inputs.join(", "));
            }
            let prior_replies: Vec<String> = parent_state
                .step_outputs
                .iter()
                .filter(|(k, _)| k.contains("mention_"))
                .filter_map(|(k, v)| {
                    let s = v.get("summary").and_then(Value::as_str)?.trim();
                    (!s.is_empty()).then(|| format!("  - {k}: {s}"))
                })
                .collect();
            if !prior_replies.is_empty() {
                inputs_summary.push_str("\nPrior coworker replies:\n");
                inputs_summary.push_str(&prior_replies.join("\n"));
                inputs_summary.push('\n');
            }

            let budget = self.config.delegation_max_tokens;
            let child_budget = ChildBudget::new(budget);
            let wall_clock = Duration::from_secs(self.config.delegation_timeout_secs.max(1));

            let exec_res = tokio::time::timeout(wall_clock, async {
                let mut child_remaining: Vec<String> = Vec::new();
                let mut budget_hit = false;
                self.emit_agent_thought(
                    run_id,
                    &delegation_id,
                    parent_step_id,
                    &child_agent_path,
                    parent_step_id,
                    "plan",
                    &format!("Planning sub-agent task for {bot_id}: {task}"),
                    child_budget.spent(),
                );
                let mut child_native = (self.config.executor == RingExecutorMode::Loop).then(|| {
                    let mut native = self.build_agent_turn(
                        bot_id,
                        task,
                        &inputs_summary,
                        None,
                        parent_state,
                    );
                    native.tools = self.loop_tools_for(&catalogue, Vec::new());
                    // A helper only does its own part, and its text is a report, not the answer.
                    native.stream = false;
                    native
                });
                let mut child_answer: Option<String> = None;
                let run_llm = self.llm_for_run(run_id);
                let mut plan_entries: std::collections::VecDeque<PlanEntry> =
                    if child_native.is_some() || catalogue.is_empty() {
                        // Tool-less personas remain strictly prose-only (empty tool catalogue).
                        Default::default()
                    } else { match plan_child_with_budget(
                    run_llm.as_ref(),
                    &persona,
                    task,
                    &inputs_summary,
                    &catalogue,
                    &mut parent_state.model_calls,
                    &mut parent_state.model_used,
                    Some((&child_budget, REPORT_BUDGET_RESERVE)),
                )
                .await
                {
                    Ok((entries, _)) => entries.into(),
                    Err(e) if e.code == "delegation_budget" => {
                        budget_hit = true;
                        Default::default()
                    }
                    Err(e) => return Err(e),
                } };

                let mut done_summaries: Vec<String> = Vec::new();
                let mut step_outputs_summary = String::new();
                let mut child_findings = Vec::new();
                let mut child_artifacts: Vec<String> = Vec::new();
                let mut child_tables: Vec<String> = Vec::new();
                let mut child_facts: BTreeMap<String, String> = parent_state.facts.clone();
                let mut child_last_error_key: Option<(String, String)> = None;
                let mut child_last_error_repeats: u8 = 0;
                let mut child_taint: Vec<Taint> = parent_state.taint.clone();
                if child_budget.spent() >= budget {
                    budget_hit = true;
                }

                if !budget_hit {
                    for idx in 0usize.. {
                        let mut native_args: Option<Value> = None;
                        let entry = if let Some(native) = child_native.as_mut() {
                            let before = parent_state.completion_tokens;
                            let turn =
                                self.native_loop_turn(run_id, native, parent_state, parent_pins, cancel)
                                    .await?;
                            let used = parent_state.completion_tokens.saturating_sub(before);
                            child_budget.charge_with_usage(
                                0,
                                "",
                                Some(sovereign_llm::TokenUsage {
                                    prompt_tokens: 0,
                                    completion_tokens: used as u32,
                                }),
                            );
                            match turn {
                                NativeLoopTurn::Tool(call) => {
                                    let intent = tool_step_title(&call.name, &call.arguments);
                                    native_args = Some(call.arguments);
                                    PlanEntry {
                                        intent,
                                        use_tool: call.name,
                                    }
                                }
                                NativeLoopTurn::Prose(text) => {
                                    child_answer = Some(Self::checked_answer(native, parent_state, &text));
                                    break;
                                }
                                NativeLoopTurn::Stop(message) => {
                                    child_remaining.push(message);
                                    break;
                                }
                                NativeLoopTurn::Cancelled => {
                                    return Err(RingError::new(
                                        "cancelled",
                                        "run cancelled during delegation",
                                    ));
                                }
                            }
                        } else if let Some(entry) = plan_entries.pop_front() {
                            entry
                        } else {
                            break;
                        };
                        if cancel.is_cancelled() {
                            return Err(RingError::new(
                                "cancelled",
                                "run cancelled during delegation",
                            ));
                        }
                        if entry.use_tool == "cannot_do" {
                            if !entry.intent.trim().is_empty() {
                                child_remaining.push(entry.intent.clone());
                            }
                            continue;
                        }
                        if child_budget.remaining()
                            < REPORT_BUDGET_RESERVE.saturating_add(MIN_CHILD_CALL_BUDGET)
                        {
                            child_remaining.push(format!(
                                "{}: stopped before call (token budget)",
                                entry.intent
                            ));
                            budget_hit = true;
                            break;
                        }

                        let Some(spec) = find_tool(&entry.use_tool) else {
                            return Err(RingError::policy_denied(format!(
                                "child attempted unknown tool '{}'",
                                entry.use_tool
                            )));
                        };
                        let allowed_child_tool =
                            matches!(spec.effect, Effect::Read | Effect::Artifact);
                        if !allowed_child_tool {
                            return Err(RingError::policy_denied(format!(
                                "tool '{}' with effect '{:?}' is forbidden in child runs",
                                entry.use_tool, spec.effect
                            )));
                        }

                        let c_step_id = format!("{delegation_id}.s{}", idx + 1);
                        self.record_audit(
                            run_id,
                            &req.user_id,
                            &req.client,
                            "ring_step_started",
                            json!({
                                "step_id": c_step_id,
                                "tool": entry.use_tool,
                                "agent_path": child_agent_path,
                                "args": { "intent": entry.intent },
                            }),
                        )?;
                        self.emit_persisted(
                            run_id,
                            "step_started",
                            json!({
                                "run_id": run_id,
                                "step_id": c_step_id,
                                "tool": entry.use_tool,
                                "title": entry.intent,
                                "agent_path": child_agent_path,
                                "attempt": 1,
                            }),
                        )?;

                        let full_schema = (spec.schema)(&child_schema_ctx);
                        let mut fill_keys: Vec<String> = full_schema
                            .get("required")
                            .and_then(|v| v.as_array())
                            .map(|arr| {
                                arr.iter()
                                    .filter_map(|v| v.as_str().map(str::to_owned))
                                    .collect()
                            })
                            .unwrap_or_default();
                        if entry.use_tool == "verify_calculation"
                            && !fill_keys.iter().any(|k| k == "csv_path")
                        {
                            fill_keys.push("csv_path".to_owned());
                        }
                        let synth_step = RecipeStepDef {
                            id: format!("c{}", idx + 1),
                            tool: entry.use_tool.clone(),
                            title: entry.intent.clone(),
                            args: BTreeMap::new(),
                            fill: fill_keys,
                            hint: Some(entry.intent.clone()),
                            context: Vec::new(),
                            agent: Some(bot_id.to_owned()),
                            on_error: "abort".to_owned(),
                            effect: Some(spec.effect),
                            only_when_slot: None,
                            only_when_nonempty: None,
                        };

                        let mut child_ctx_summary = inputs_summary.clone();
                        if let Ok((mem_section, _)) =
                            self.load_prompt_memory(&req.user_id, Some(bot_id), task)
                        {
                            if !mem_section.trim().is_empty() {
                                child_ctx_summary.push_str("\nMemory:\n");
                                child_ctx_summary.push_str(&mem_section);
                            }
                        }
                        if !step_outputs_summary.is_empty() {
                            child_ctx_summary.push_str("\nEarlier steps:\n");
                            child_ctx_summary.push_str(&step_outputs_summary);
                        }
                        if !child_schema_ctx.handles.is_empty() {
                            child_ctx_summary.push_str("\nAvailable files:\n");
                            for (h, rec) in &child_schema_ctx.handles {
                                child_ctx_summary.push_str(&format!("  {h}: {}\n", rec.path));
                            }
                        }

                        let run_llm = self.llm_for_run(run_id);
                        // Fix2/P2: seed the child fill with the parent's produced
                        // artifacts so `attachments` / `copy_files` enums (and
                        // their validation) know the handed-off ids.
                        let child_extra = ExtraFillHandles {
                            artifacts: parent_state.run_artifacts.clone(),
                            ..Default::default()
                        };
                        let mut filled_args = if let Some(args) = native_args { args } else { match fill_args_with_budget(
                            run_llm.as_ref(),
                            &synth_step,
                            &child_schema_ctx,
                            task,
                            &child_ctx_summary,
                            &mut parent_state.model_calls,
                            &mut parent_state.model_used,
                            Some(&child_extra),
                            Some((&child_budget, REPORT_BUDGET_RESERVE)),
                        )
                        .await
                        {
                            Ok((args, _)) => args,
                            Err(e) if e.code == "delegation_budget" => {
                                self.record_audit(
                                    run_id,
                                    &req.user_id,
                                    &req.client,
                                    "ring_step_result",
                                    json!({
                                        "step_id": c_step_id,
                                        "tool": entry.use_tool,
                                        "status": "skipped",
                                        "agent_path": child_agent_path,
                                        "artifact_ids": [],
                                        "taint_added": [],
                                        "error": { "code": e.code, "message": e.message },
                                    }),
                                )?;
                                self.emit_persisted(
                                    run_id,
                                    "step_result",
                                    json!({
                                        "run_id": run_id,
                                        "step_id": c_step_id,
                                        "status": "skipped",
                                        "summary": e.message,
                                        "output_preview": Value::Null,
                                        "agent_path": child_agent_path,
                                        "artifacts": [],
                                        "taint_added": [],
                                        "duration_ms": 0u64,
                                        "error": { "code": e.code, "message": e.message },
                                    }),
                                )?;
                                child_remaining.push(format!(
                                    "{}: stopped before call (token budget)",
                                    entry.intent
                                ));
                                budget_hit = true;
                                break;
                            }
                            Err(e) => return Err(e),
                        } };

                        self.emit_agent_thought(
                            run_id,
                            &delegation_id,
                            parent_step_id,
                            &child_agent_path,
                            &c_step_id,
                            "step",
                            &format!("{}: {}", entry.use_tool, entry.intent),
                            child_budget.spent(),
                        );
                        let call_id = child_native
                            .as_ref()
                            .and_then(|n| n.pending_call_id.clone())
                            .unwrap_or_else(|| {
                                format!("tc_{}", &uuid::Uuid::new_v4().simple().to_string()[..8])
                            });
                        let event_args = if child_native.is_some() {
                            mask_tool_argument_leaves(&filled_args)
                        } else {
                            redact_and_cap_value(&filled_args, 256)
                        };
                        self.emit_persisted(
                            run_id,
                            "tool_call",
                            json!({
                                "run_id": run_id,
                                "id": call_id,
                                "name": entry.use_tool,
                                "arguments": event_args,
                                "step_id": c_step_id,
                            }),
                        )?;

                        let call_args = filled_args.clone();
                        let step_timer = Instant::now();
                        let step_res = if entry.use_tool == "ask_agent" {
                            self.execute_ask_agent_tool(
                                run_id,
                                req,
                                &c_step_id,
                                &filled_args,
                                &child_agent_path,
                                depth + 1,
                                parent_state,
                                parent_pins,
                                &mut child_schema_ctx,
                                cancel,
                            )
                            .await
                        } else {
                            let child_evidence =
                                build_run_evidence(task, &child_facts, &parent_state.step_outputs);
                            if entry.use_tool == "make_docx" && child_native.is_none() {
                                let run_llm = self.llm_for_run(run_id);
                                let verif = verify_or_retry_make_docx_args(
                                    run_llm.as_ref(),
                                    &synth_step,
                                    &child_schema_ctx,
                                    task,
                                    &child_ctx_summary,
                                    &child_extra,
                                    &child_facts,
                                    &child_evidence,
                                    &mut filled_args,
                                    &mut parent_state.model_calls,
                                    &mut parent_state.model_used,
                                )
                                .await;
                                let _ = self.emit_persisted(
                                    run_id,
                                    "verifier",
                                    json!({
                                        "run_id": run_id,
                                        "step_id": c_step_id,
                                        "ok": verif.ok,
                                        "unsupported": verif.unsupported,
                                    }),
                                );
                            }
                            let mail_ctx = MailToolCtx {
                                mail_config: &self.mail_config,
                                mail_transport: self.mail_transport.as_deref(),
                                mail_reader: self.mail_reader.as_deref(),
                                artifacts: self.artifacts.as_deref(),
                                run_artifacts: &parent_state.run_artifacts,
                                user_attachments: &parent_state.user_attachments,
                                evidence: &child_evidence,
                                facts: &child_facts,
                            };
                            let run_caller = self.resolve_caller_for_run(run_id, req);
                            let doc_ctx = DocToolCtx {
                                extractor: self.extractor.as_deref(),
                                tool_deps: self.tool_deps.as_deref(),
                                allow_vision: bot_id == "inspector",
                                caller: run_caller.as_ref(),
                            };
                            let mut tool_ctx = ToolRunCtx {
                                host: self.host.as_ref(),
                                roots: &self.roots,
                                store: &self.store,
                                pins: parent_pins,
                                schema_ctx: &mut child_schema_ctx,
                                run_id,
                                step_id: &c_step_id,
                                user_id: &req.user_id,
                                has_content_taint: child_taint
                                    .iter()
                                    .any(|t| t.level == TaintLevel::Content),
                                bot_id: Some(bot_id.to_owned()),
                                thread_id: None,
                            };
                            let run_llm = self.llm_for_run(run_id);
                            let mut ext_ctx = ExtractRunCtx {
                                llm: run_llm.as_ref(),
                                model_calls: &mut parent_state.model_calls,
                                model_used: &mut parent_state.model_used,
                                progress_tx: None,
                            };
                            preview_with_extract(
                                &entry.use_tool,
                                filled_args,
                                &mut tool_ctx,
                                Some(&mail_ctx),
                                Some(&doc_ctx),
                                Some(&mut ext_ctx),
                            )
                            .await
                        };

                        match step_res {
                            Ok(PreviewOutcome::Result { value, taint_added }) => {
                                child_taint.extend(taint_added.clone());
                                if let Some(native) = child_native.as_mut() {
                                    native.last_failure = None;
                                    native.last_error_key = None;
                                    native.last_error_repeats = 0;
                                    let shown = self
                                        .with_similar_files(
                                            &entry.use_tool,
                                            &call_args,
                                            &native.task,
                                            value.clone(),
                                            parent_pins,
                                            &mut child_taint,
                                            &c_step_id,
                                        )
                                        .await;
                                    self.emit_native_tool_result(
                                        run_id, native, &c_step_id, &entry.use_tool, true, shown,
                                        None,
                                    )?;
                                }
                                extract_facts_from_child_tool_result(
                                    &entry.use_tool,
                                    idx,
                                    &value,
                                    &mut child_facts,
                                );
                                merge_facts_from_tool_value(&value, &mut child_facts);
                                if let Some(tid) = value.get("table").and_then(|v| v.as_str()) {
                                    if !child_tables.iter().any(|existing| existing == tid) {
                                        child_tables.push(tid.to_owned());
                                    }
                                }

                                let mut step_arts: Vec<String> = Vec::new();
                                if let Some(created) =
                                    value.get("created_artifacts").and_then(|v| v.as_array())
                                {
                                    for art in created {
                                        if let Some(id) = art.get("id").and_then(|v| v.as_str()) {
                                            step_arts.push(id.to_owned());
                                            child_artifacts.push(id.to_owned());
                                            if !parent_state.run_artifacts.iter().any(|a| a == id) {
                                                parent_state.run_artifacts.push(id.to_owned());
                                            }
                                            self.emit_persisted(
                                                run_id,
                                                "artifact",
                                                json!({
                                                    "run_id": run_id,
                                                    "step_id": c_step_id,
                                                    "id": id,
                                                    "kind": art.get("kind").cloned().unwrap_or(Value::Null),
                                                    "path": art.get("path").cloned().unwrap_or(Value::Null),
                                                    "sha256": art.get("sha256").cloned().unwrap_or(Value::Null),
                                                }),
                                            )?;
                                        }
                                    }
                                }

                                done_summaries.push(entry.intent.clone());
                                if matches!(entry.use_tool.as_str(), "search_files" | "list_dir") {
                                    let count = value
                                        .get("count")
                                        .and_then(|v| v.as_u64())
                                        .unwrap_or(child_schema_ctx.handles.len() as u64);
                                    step_outputs_summary.push_str(&format!(
                                        "- {} ({}): {} entries available in file handles\n",
                                        entry.use_tool, entry.intent, count
                                    ));
                                } else {
                                    let clipped_val = sanitize_prose_context_value(
                                        &truncate_json_strings_for_summary(&value, 180),
                                    );
                                    let wrapped_val = wrap_untrusted_context_value(&clipped_val);
                                    let out_s = serde_json::to_string(&wrapped_val).unwrap_or_default();
                                    step_outputs_summary.push_str(&format!(
                                        "- {} ({}): {}\n",
                                        entry.use_tool,
                                        neutralize_evidence_markers(&entry.intent),
                                        out_s
                                    ));
                                }
                                if let Some(f) = value.get("file").and_then(|v| v.as_str()) {
                                    if let Some(t) = value.get("text").and_then(|v| v.as_str()) {
                                        let snip: String = t
                                            .lines()
                                            .filter(|l| !l.starts_with("---"))
                                            .collect::<Vec<_>>()
                                            .join(" ")
                                            .chars()
                                            .take(200)
                                            .collect();
                                        if !snip.is_empty() && child_findings.len() < 8 {
                                            child_findings.push(crate::ring::types::AgentFinding {
                                                claim: wrap_evidence(&snip),
                                                source: f.to_owned(),
                                            });
                                        }
                                    }
                                }

                                self.record_audit(
                                    run_id,
                                    &req.user_id,
                                    &req.client,
                                    "ring_step_result",
                                    json!({
                                        "step_id": c_step_id,
                                        "tool": entry.use_tool,
                                        "status": "done",
                                        "agent_path": child_agent_path,
                                        "artifact_ids": step_arts,
                                        "taint_added": taint_added,
                                        "error": Value::Null,
                                    }),
                                )?;
                                self.emit_persisted(
                                    run_id,
                                    "step_result",
                                    json!({
                                        "run_id": run_id,
                                        "step_id": c_step_id,
                                        "status": "done",
                                        "summary": entry.intent,
                                        "output_preview": value,
                                        "agent_path": child_agent_path,
                                        "artifacts": step_arts,
                                        "taint_added": taint_added,
                                        "duration_ms": step_timer.elapsed().as_millis() as u64,
                                        "error": Value::Null,
                                    }),
                                )?;
                            }
                            Ok(PreviewOutcome::Approval { .. }) => {
                                return Err(RingError::policy_denied(
                                    "child runs cannot trigger approval actions",
                                ));
                            }
                            Err(e) => {
                                self.record_audit(
                                    run_id,
                                    &req.user_id,
                                    &req.client,
                                    "ring_step_result",
                                    json!({
                                        "step_id": c_step_id,
                                        "tool": entry.use_tool,
                                        "status": "failed",
                                        "agent_path": child_agent_path,
                                        "artifact_ids": [],
                                        "taint_added": [],
                                        "error": { "code": e.code, "message": e.message },
                                    }),
                                )?;
                                self.emit_persisted(
                                    run_id,
                                    "step_result",
                                    json!({
                                        "run_id": run_id,
                                        "step_id": c_step_id,
                                        "status": "failed",
                                        "summary": e.message,
                                        "output_preview": Value::Null,
                                        "agent_path": child_agent_path,
                                        "artifacts": [],
                                        "taint_added": [],
                                        "duration_ms": step_timer.elapsed().as_millis() as u64,
                                        "error": { "code": e.code, "message": e.message },
                                    }),
                                )?;
                                if let Some(native) = child_native.as_mut() {
                                    let feedback = native_loop_error_feedback(
                                        &entry.use_tool, &call_args, e.code, &e.message,
                                    );
                                    let give_up = record_native_error_repeat(
                                        &mut native.last_error_key,
                                        &mut native.last_error_repeats,
                                        &entry.use_tool,
                                        e.code,
                                    );
                                    native.last_failure = Some(feedback.clone());
                                    if matches!(e.code, "pin_violation" | "policy_denied") {
                                        native.asked_other_route = true;
                                    }
                                    self.emit_native_tool_result(
                                        run_id, native, &c_step_id, &entry.use_tool, false,
                                        Value::Null, Some(&feedback),
                                    )?;
                                    if give_up {
                                        Self::wrap_up_native_loop(
                                            native,
                                            &format!("The same step failed three times ({feedback})."),
                                        );
                                    }
                                    continue;
                                }
                                if is_non_retriable_child_error(e.code) {
                                    return Err(e);
                                }
                                let feedback = native_loop_error_feedback(
                                    &entry.use_tool,
                                    &call_args,
                                    e.code,
                                    &e.message,
                                );
                                let give_up = record_native_error_repeat(
                                    &mut child_last_error_key,
                                    &mut child_last_error_repeats,
                                    &entry.use_tool,
                                    e.code,
                                );
                                step_outputs_summary.push_str(&format!(
                                    "Step {} ({}) error: {feedback}\n",
                                    c_step_id, entry.use_tool
                                ));
                                if give_up {
                                    child_remaining.push(format!(
                                        "The same step failed three times ({feedback})."
                                    ));
                                    break;
                                }
                                if child_native.is_none() {
                                    plan_entries.push_front(entry);
                                }
                                continue;
                            }
                        }
                    }
                }

                if prompt_requests_write_or_send(task) {
                    let note = "Delegated coworker runs are read-only and cannot save files or send messages; run this as an approval-gated parent step.".to_owned();
                    if !child_remaining.iter().any(|r| r == &note) {
                        child_remaining.push(note);
                    }
                }
                let tokens_used_before_report = child_budget.spent();
                self.emit_agent_thought(
                    run_id,
                    &delegation_id,
                    parent_step_id,
                    &child_agent_path,
                    parent_step_id,
                    "report",
                    &format!(
                        "Synthesizing {bot_id} report ({} steps completed)",
                        done_summaries.len()
                    ),
                    tokens_used_before_report,
                );
                let mut report = if budget_hit {
                    budget_exceeded_report(BudgetExceededContext {
                        done_summaries: &done_summaries,
                        findings: child_findings,
                        tables: child_tables,
                        artifacts: child_artifacts,
                        remaining: child_remaining,
                        facts: child_facts,
                        tokens_used: tokens_used_before_report,
                        budget,
                    })
                } else {
                    let run_llm = self.llm_for_run(run_id);
                    let direct = child_native.as_ref().map(|native| {
                        let failure = native.last_failure.clone().or_else(|| native.wrap_up.clone());
                        child_remaining.extend(failure);
                        let summary = child_answer
                            .take()
                            .filter(|t| !t.trim().is_empty())
                            .unwrap_or_else(|| child_remaining.join(" "));
                        AgentReport {
                            ok: child_remaining.is_empty(),
                            summary,
                            findings: std::mem::take(&mut child_findings),
                            tables: Vec::new(),
                            artifacts: Vec::new(),
                            remaining: child_remaining.clone(),
                            facts: BTreeMap::new(),
                            error: None,
                        }
                    });
                    let reported = if let Some(report) = direct {
                        Ok((report, 0))
                    } else { call_child_report_with_budget(
                        run_llm.as_ref(),
                        &persona,
                        task,
                        &step_outputs_summary,
                        &child_remaining,
                        &mut parent_state.model_calls,
                        &mut parent_state.model_used,
                        Some((&child_budget, 0)),
                    )
                    .await };
                    match reported {
                        Ok((mut rep, _)) => {
                            rep.tables = child_tables;
                            rep.artifacts = child_artifacts;
                            rep.facts = child_facts;
                            if !child_remaining.is_empty() {
                                for rem in &child_remaining {
                                    if !rep.remaining.iter().any(|r| r == rem) {
                                        rep.remaining.push(rem.clone());
                                    }
                                }
                            }
                            let spent = child_budget.spent();
                            if spent > budget {
                                budget_exceeded_report(BudgetExceededContext {
                                    done_summaries: &done_summaries,
                                    findings: rep.findings,
                                    tables: rep.tables,
                                    artifacts: rep.artifacts,
                                    remaining: rep.remaining,
                                    facts: rep.facts,
                                    tokens_used: spent,
                                    budget,
                                })
                            } else {
                                rep
                            }
                        }
                        Err(e) if e.code == "delegation_budget" => {
                            budget_exceeded_report(BudgetExceededContext {
                                done_summaries: &done_summaries,
                                findings: child_findings,
                                tables: child_tables,
                                artifacts: child_artifacts,
                                remaining: child_remaining,
                                facts: child_facts,
                                tokens_used: child_budget.spent(),
                                budget,
                            })
                        }
                        Err(e) => return Err(e),
                    }
                };

                if budget_hit
                    || report
                        .error
                        .as_ref()
                        .is_some_and(|e| e.code == "delegation_budget")
                {
                    let used = child_budget.spent();
                    let bnote = format!(
                        "{bot_id} reached its delegation budget ({used}/{budget} tokens); partial results returned."
                    );
                    if !report
                        .remaining
                        .iter()
                        .any(|r| r.contains("delegation budget"))
                    {
                        report.remaining.push(bnote.clone());
                    }
                    if !report.summary.to_ascii_lowercase().contains("token budget") {
                        report.summary.push_str(&format!(" ({bnote})"));
                    }
                    self.emit_agent_thought(
                        run_id,
                        &delegation_id,
                        parent_step_id,
                        &child_agent_path,
                        parent_step_id,
                        "budget",
                        &bnote,
                        used,
                    );
                }

                for (tid, tbl) in child_schema_ctx.tables {
                    parent_schema_ctx.tables.insert(tid.clone(), tbl.clone());
                    parent_state.tables.insert(tid, tbl);
                }
                parent_schema_ctx.next_table = parent_schema_ctx
                    .next_table
                    .max(child_schema_ctx.next_table);
                parent_state.next_table = parent_schema_ctx.next_table;

                Ok((report, child_budget.spent()))
            })
            .await;

            match exec_res {
                Ok(Ok((report, tokens_used))) => {
                    self.record_audit(
                        run_id,
                        &req.user_id,
                        &req.client,
                        "ring_delegation",
                        json!({
                            "delegation_id": delegation_id,
                            "bot_id": bot_id,
                            "depth": depth,
                            "status": if report.ok { "finished" } else { "budget_stopped" },
                            "tokens_used": tokens_used,
                        }),
                    )?;
                    self.emit_persisted(
                        run_id,
                        "delegation",
                        json!({
                            "run_id": run_id,
                            "delegation_id": delegation_id,
                            "parent_step_id": parent_step_id,
                            "agent_path": child_agent_path,
                            "bot_id": bot_id,
                            "task": task,
                            "status": "finished",
                            "depth": depth,
                            "tokens_used": tokens_used,
                            "report": report,
                        }),
                    )?;
                    Ok((report, delegation_id))
                }
                Ok(Err(e)) => {
                    let spent = child_budget.spent();
                    let report = failed_agent_report(&e);
                    self.record_audit(
                        run_id,
                        &req.user_id,
                        &req.client,
                        "ring_delegation",
                        json!({
                            "delegation_id": delegation_id,
                            "bot_id": bot_id,
                            "depth": depth,
                            "status": "failed",
                            "tokens_used": spent,
                        }),
                    )?;
                    let _ = self.emit_persisted(
                        run_id,
                        "delegation",
                        json!({
                            "run_id": run_id,
                            "delegation_id": delegation_id,
                            "parent_step_id": parent_step_id,
                            "agent_path": child_agent_path,
                            "bot_id": bot_id,
                            "task": task,
                            "status": "failed",
                            "depth": depth,
                            "tokens_used": spent,
                            "report": report,
                        }),
                    );
                    Err(e)
                }
                Err(_) => {
                    let spent = child_budget.spent();
                    let err = RingError::new("timeout", "sub-agent exceeded 120s wall clock limit");
                    let report = failed_agent_report(&err);
                    self.record_audit(
                        run_id,
                        &req.user_id,
                        &req.client,
                        "ring_delegation",
                        json!({
                            "delegation_id": delegation_id,
                            "bot_id": bot_id,
                            "depth": depth,
                            "status": "timeout",
                            "tokens_used": spent,
                        }),
                    )?;
                    let _ = self.emit_persisted(
                        run_id,
                        "delegation",
                        json!({
                            "run_id": run_id,
                            "delegation_id": delegation_id,
                            "parent_step_id": parent_step_id,
                            "agent_path": child_agent_path,
                            "bot_id": bot_id,
                            "task": task,
                            "status": "failed",
                            "depth": depth,
                            "tokens_used": spent,
                            "report": report,
                        }),
                    );
                    Err(err)
                }
            }
        })
    }
}

/// User-facing summary for failed delegations/steps: raw internal extraction
/// errors ("unsupported extension ...") are mapped to plain guidance; everything
/// else passes through untouched so audit records keep the original detail
/// (which stays in `remaining`/`error`).
fn user_facing_failure_summary(err: &RingError) -> String {
    if err.message.contains("unsupported extension") {
        "I couldn't open that file type here — point me at a PDF, Word, Excel, CSV, Markdown, text or image file instead.".to_owned()
    } else {
        err.message.clone()
    }
}

/// Build a structured failed `AgentReport` (`ok: false`) for delegation plan/execution errors.
fn failed_agent_report(err: &RingError) -> AgentReport {
    AgentReport {
        ok: false,
        summary: user_facing_failure_summary(err),
        findings: Vec::new(),
        tables: Vec::new(),
        artifacts: Vec::new(),
        remaining: vec![err.message.clone()],
        facts: BTreeMap::new(),
        error: Some(AgentReportError {
            code: err.code.to_owned(),
            message: err.message.clone(),
        }),
    }
}

enum EmailSendOutcome {
    Sent(Value),
    UserUndone,
    RunCancelled,
}

fn resolve_contact_slot_if_needed(
    store: &RingStore,
    user_id: &str,
    sdef: &SlotDef,
    val: Value,
    allow_direct_email: bool,
    missing_required_msg: &mut Option<String>,
) -> RingResult<Value> {
    if val.is_null() {
        return Ok(val);
    }
    match sdef.slot_type.as_str() {
        "contact" => {
            let Some(words) = val.as_str() else {
                return Ok(val);
            };
            if allow_direct_email && words.contains('@') {
                if let Ok(addr) = extract_bare_email_from_header(words) {
                    return Ok(Value::String(addr));
                }
            }
            match resolve_contact_words(store, user_id, words)? {
                ContactResolution::One(c) => Ok(Value::String(c.email)),
                ContactResolution::Zero | ContactResolution::Ambiguous(_) => {
                    if missing_required_msg.is_none() {
                        *missing_required_msg = Some(if allow_direct_email {
                            format!(
                                "I could not tell who \"{words}\" is. Add the contact or use an email address."
                            )
                        } else {
                            format!("I could not resolve \"{words}\" to a saved contact.")
                        });
                    }
                    Ok(Value::Null)
                }
            }
        }
        "contact_list" => {
            let Some(arr) = val.as_array() else {
                return Ok(val);
            };
            let mut resolved = Vec::with_capacity(arr.len());
            for item in arr {
                let Some(words) = item.as_str() else {
                    continue;
                };
                if words.contains('@') {
                    if let Ok(addr) = extract_bare_email_from_header(words) {
                        resolved.push(Value::String(addr));
                        continue;
                    }
                }
                match resolve_contact_words(store, user_id, words)? {
                    ContactResolution::One(c) => resolved.push(Value::String(c.email)),
                    ContactResolution::Zero | ContactResolution::Ambiguous(_) => {
                        if missing_required_msg.is_none() {
                            *missing_required_msg = Some(format!(
                                "I could not tell who \"{words}\" is. Add the contact or use an email address."
                            ));
                        }
                        return Ok(Value::Null);
                    }
                }
            }
            Ok(Value::Array(resolved))
        }
        _ => Ok(val),
    }
}

fn is_latest_request(prompt: &str) -> bool {
    let words: Vec<_> = prompt
        .split(|ch: char| !ch.is_ascii_alphanumeric())
        .filter(|word| !word.is_empty())
        .collect();
    words.iter().any(|word| {
        ["latest", "last", "newest"]
            .iter()
            .any(|term| word.eq_ignore_ascii_case(term))
    }) || words
        .windows(2)
        .any(|pair| pair[0].eq_ignore_ascii_case("most") && pair[1].eq_ignore_ascii_case("recent"))
}

fn resolve_slot_value(
    sname: &str,
    sdef: &SlotDef,
    model_val: Option<&Value>,
    preferred_dest: Option<&str>,
    missing_required_msg: &mut Option<String>,
) -> Value {
    match model_val {
        Some(v) if !v.is_null() => v.clone(),
        _ => {
            if sname == "dest" && sdef.slot_type == "vpath_dir" {
                if let Some(mem_dest) = preferred_dest {
                    return Value::String(mem_dest.to_owned());
                }
            }
            if let Some(default_val) = &sdef.default {
                default_val.clone()
            } else {
                if sdef.required && missing_required_msg.is_none() {
                    let desc = if sdef.description.is_empty() {
                        sname
                    } else {
                        &sdef.description
                    };
                    *missing_required_msg = Some(format!("I need to know: {desc}"));
                }
                Value::Null
            }
        }
    }
}

#[derive(Default)]
struct ExpandedPlan {
    instances: Vec<PlanInstanceMeta>,
    steps: Vec<PlanStep>,
    step_meta: BTreeMap<String, PlannedStepMeta>,
    extra_pins: PlanPins,
    cannot_do_lines: Vec<String>,
}

enum RingApprovalDecision {
    Proceed(DecisionExtras),
    Denied {
        err_code: &'static str,
        err_msg: &'static str,
    },
    Cancelled,
}

fn instance_prefix(idx: usize) -> String {
    if idx < 26 {
        let ch = (b'a' + idx as u8) as char;
        ch.to_string()
    } else {
        format!("i{}", idx + 1)
    }
}

fn instance_step_outputs(
    all_outputs: &BTreeMap<String, Value>,
    prefix: &str,
) -> BTreeMap<String, Value> {
    let mut scoped = all_outputs.clone();
    let dot_prefix = format!("{prefix}.");
    for (k, v) in all_outputs {
        if let Some(local) = k.strip_prefix(&dot_prefix) {
            scoped.insert(local.to_owned(), v.clone());
        }
    }
    scoped
}

fn build_instance_state_summary(schema_ctx: &SchemaCtx, state: &RunState) -> String {
    let mut lines = String::new();
    for (h, rec) in &schema_ctx.handles {
        lines.push_str(&format!("file {h}: {} ({})\n", rec.name, rec.path));
    }
    for art in &state.run_artifacts {
        lines.push_str(&format!("artifact: artifact:/{art}\n"));
    }
    for (k, v) in &state.facts {
        lines.push_str(&format!("fact {k} = {v}\n"));
    }
    for (sid, val) in &state.step_outputs {
        if let Some(moved) = val.get("applied").and_then(|v| v.as_u64()) {
            lines.push_str(&format!("step {sid}: applied={moved}\n"));
        } else if let Some(cnt) = val.get("count").and_then(|v| v.as_u64()) {
            lines.push_str(&format!("step {sid}: count={cnt}\n"));
        }
    }
    lines
}

fn append_planner_instance_context(out: &mut String, prefix: &str, state: &RunState) {
    if let Some(inst) = state.instances.iter().find(|i| i.prefix == prefix) {
        if !inst.intent.trim().is_empty() {
            out.push_str(&format!(
                "Target sub-step ({prefix}): {}\n",
                inst.intent.trim()
            ));
        }
    }
    for inst in &state.instances {
        if inst.prefix == prefix {
            continue;
        }
        let Some(slot_map) = state.slots.get(&inst.prefix) else {
            continue;
        };
        let pairs: Vec<String> = slot_map
            .iter()
            .filter(|(_, v)| !v.is_null())
            .map(|(k, v)| match v.as_str() {
                Some(s) => format!("{k}={s}"),
                None => format!("{k}={v}"),
            })
            .collect();
        if !pairs.is_empty() {
            out.push_str(&format!(
                "Earlier step ({}) already used slots: {}\n",
                inst.prefix,
                pairs.join(", ")
            ));
        }
    }
}

fn normalize_move_dest_nesting(filled: &mut Value, preferred_dest: Option<&str>) {
    let Some(pref) = preferred_dest.map(|s| s.trim_end_matches('/')) else {
        return;
    };
    let Some(leaf) = pref.rsplit('/').next().filter(|s| !s.is_empty()) else {
        return;
    };
    let Some(dest_str) = filled
        .get("dest")
        .and_then(|v| v.as_str())
        .map(|s| s.trim_end_matches('/'))
    else {
        return;
    };
    if !dest_str.eq_ignore_ascii_case(pref) {
        return;
    }
    if let Some(groups) = filled.get_mut("groups").and_then(|v| v.as_array_mut()) {
        for group in groups {
            if let Some(folder) = group.get("folder").and_then(|v| v.as_str()) {
                if folder.trim().eq_ignore_ascii_case(leaf) {
                    if let Some(obj) = group.as_object_mut() {
                        obj.insert("folder".into(), Value::String(String::new()));
                    }
                }
            }
        }
    }
}

fn normalize_doc_extract_invoice_args(filled: &mut Value, schema_ctx: &SchemaCtx) {
    let Some(obj) = filled.as_object_mut() else {
        return;
    };
    let mut handles: Vec<&String> = schema_ctx
        .handles
        .iter()
        .filter(|(_, rec)| !rec.is_dir)
        .map(|(h, _)| h)
        .collect();
    handles.sort_by_key(|h| h.strip_prefix('f').and_then(|n| n.parse::<usize>().ok()));
    handles.truncate(40);
    if !handles.is_empty() {
        obj.insert(
            "files".to_owned(),
            Value::Array(
                handles
                    .into_iter()
                    .map(|h| Value::String(h.clone()))
                    .collect(),
            ),
        );
    }
    if let Some(fields) = obj.get_mut("fields").and_then(|v| v.as_array_mut()) {
        let has_non_count_numeric = fields.iter().any(|f| {
            let ty = f.get("type").and_then(|v| v.as_str()).unwrap_or("");
            let name = f.get("name").and_then(|v| v.as_str()).unwrap_or("");
            matches!(ty, "number" | "money") && name != "count" && !name.ends_with("_count")
        });
        if has_non_count_numeric {
            fields.retain(|f| {
                let name = f.get("name").and_then(|v| v.as_str()).unwrap_or("");
                name != "count" && !name.ends_with("_count")
            });
        }
    }
}

fn render_best_effort_args(
    args: &BTreeMap<String, Value>,
    slots: &BTreeMap<String, Value>,
    slot_defs: &BTreeMap<String, SlotDef>,
    run_user: &str,
    run_date: &str,
) -> Value {
    let empty_outputs = BTreeMap::new();
    let empty_facts = BTreeMap::new();
    let tctx = TemplateCtx {
        slots,
        slot_defs,
        step_outputs: &empty_outputs,
        facts: &empty_facts,
        run_user,
        run_date,
    };
    render_args_map(args, &tctx).unwrap_or_else(|_| {
        Value::Object(args.iter().map(|(k, v)| (k.clone(), v.clone())).collect())
    })
}

fn render_best_effort_title(
    tmpl: &str,
    slots: &BTreeMap<String, Value>,
    slot_defs: &BTreeMap<String, SlotDef>,
    run_user: &str,
    run_date: &str,
) -> String {
    let empty_outputs = BTreeMap::new();
    let empty_facts = BTreeMap::new();
    let tctx = TemplateCtx {
        slots,
        slot_defs,
        step_outputs: &empty_outputs,
        facts: &empty_facts,
        run_user,
        run_date,
    };
    let mut sanitized = tmpl.to_owned();
    let is_empty_slot = |expr: &str| -> bool {
        let Some(name) = expr.trim().strip_prefix("slots.") else {
            return false;
        };
        matches!(slots.get(name), None | Some(Value::Null))
            || slots
                .get(name)
                .and_then(Value::as_str)
                .is_some_and(|s| s.trim().is_empty())
    };
    for prep in [" since ", " from ", " in ", " to ", " for "] {
        while let Some(pos) = sanitized.find(prep) {
            let after = &sanitized[pos + prep.len()..];
            if let Some(rest) = after.strip_prefix("{{") {
                if let Some(end) = rest.find("}}") {
                    if is_empty_slot(&rest[..end]) {
                        let cut_end = pos + prep.len() + 2 + end + 2;
                        sanitized.replace_range(pos..cut_end, "");
                        continue;
                    }
                }
            }
            break;
        }
    }
    let rendered = match render_string(&sanitized, &tctx) {
        Ok(s) => s,
        Err(_) => {
            let mut out = String::with_capacity(sanitized.len());
            let mut rest = sanitized.as_str();
            while let Some(start) = rest.find("{{") {
                out.push_str(&rest[..start]);
                let after = &rest[start + 2..];
                let Some(end) = after.find("}}") else {
                    break;
                };
                let token = format!("{{{{{}}}}}", &after[..end]);
                if let Ok(resolved) = render_string(&token, &tctx) {
                    out.push_str(&resolved);
                }
                rest = &after[end + 2..];
            }
            out.push_str(rest);
            out
        }
    };
    rendered.split_whitespace().collect::<Vec<_>>().join(" ")
}

fn format_file_context_lines(items: &[Value]) -> Option<String> {
    let mut lines = Vec::new();
    for item in items {
        let h = item.get("h").and_then(|v| v.as_str())?;
        let name_raw = item.get("name").and_then(|v| v.as_str())?;
        let path_raw = item.get("path").and_then(|v| v.as_str())?;
        let name = neutralize_evidence_markers(&name_raw.replace(['\r', '\n'], " "));
        let path = neutralize_evidence_markers(&path_raw.replace(['\r', '\n'], " "));
        let is_dir = item
            .get("is_dir")
            .and_then(|v| v.as_bool())
            .unwrap_or(false);
        if is_dir {
            lines.push(format!("  {h}: {name} [existing folder]\n"));
            continue;
        }
        let date = item
            .get("modified")
            .and_then(|v| v.as_str())
            .and_then(|m| m.get(..10))
            .filter(|d| d.len() == 10 && d.as_bytes()[4] == b'-' && d.as_bytes()[7] == b'-');
        let line = match date {
            Some(d) => format!("  {h}: {name} ({path}) [{d}]\n"),
            None => format!("  {h}: {name} ({path})\n"),
        };
        lines.push(line);
    }
    if lines.is_empty() {
        return None;
    }
    let mut block = String::new();
    for line in lines {
        if block.chars().count() + line.chars().count() > 8000 {
            break;
        }
        block.push_str(&line);
    }
    Some(wrap_evidence(&block))
}

fn artifact_summary_info(state: &RunState, art_id: &str) -> (String, u64) {
    let bare = art_id.strip_prefix("artifact:/").unwrap_or(art_id);
    for step_val in state.step_outputs.values() {
        if let Some(created) = step_val.get("created_artifacts").and_then(|v| v.as_array()) {
            for item in created {
                if item.get("id").and_then(|v| v.as_str()) == Some(bare) {
                    let name = item
                        .get("path")
                        .and_then(|v| v.as_str())
                        .and_then(|p| Path::new(p).file_name())
                        .and_then(|s| s.to_str())
                        .unwrap_or(bare)
                        .to_owned();
                    let size = item.get("size").and_then(|v| v.as_u64()).unwrap_or(0);
                    return (name, size);
                }
            }
        }
    }
    (bare.to_owned(), 0)
}

/// Validates and filters `email_draft` attachment candidates against allowed IDs,
/// extension policy, root confinement, and byte/count limits, dropping invalid entries
/// with step warnings instead of failing the draft.
fn filter_valid_email_draft_attachments(
    rendered_args: &mut Value,
    schema_ctx: &SchemaCtx,
    state: &RunState,
    roots: &RingRoots,
    artifacts: Option<&ArtifactRegistry>,
    mail_config: &MailPolicyConfig,
) -> Vec<String> {
    let mut warnings = Vec::new();
    let Some(obj) = rendered_args.as_object_mut() else {
        return warnings;
    };
    let Some(raw_list) = obj.get("attachments").and_then(|v| v.as_array()).cloned() else {
        return warnings;
    };
    let max_bytes = (mail_config.max_attachment_mb as u64) * 1024 * 1024;
    let mut total_bytes = 0u64;
    let mut kept: Vec<Value> = Vec::new();

    for item in raw_list {
        let Some(spec) = item.as_str() else {
            warnings.push("Dropped non-string attachment candidate".to_owned());
            continue;
        };
        if kept.len() >= mail_config.max_attachments {
            warnings.push(format!(
                "Dropped attachment '{spec}': exceeds max_attachments ({})",
                mail_config.max_attachments
            ));
            continue;
        }
        if let Some(art_id) = spec.strip_prefix("artifact:/") {
            if !state.run_artifacts.iter().any(|a| a == art_id || a == spec) {
                warnings.push(format!("Dropped unknown artifact attachment '{spec}'"));
                continue;
            }
            let Some(reg) = artifacts else {
                warnings.push(format!(
                    "Dropped artifact attachment '{spec}': artifact registry unavailable"
                ));
                continue;
            };
            match reg.get_bytes(art_id) {
                Ok(Some(loaded)) => {
                    let ext = Path::new(&loaded.metadata.path)
                        .extension()
                        .and_then(|s| s.to_str())
                        .map(|s| s.to_ascii_lowercase())
                        .unwrap_or_default();
                    if !ALLOWED_ATTACHMENT_EXTENSIONS.contains(&ext.as_str()) {
                        warnings.push(format!(
                            "Dropped artifact attachment '{spec}': disallowed extension"
                        ));
                        continue;
                    }
                    let size = loaded.bytes.len() as u64;
                    if total_bytes.saturating_add(size) > max_bytes {
                        warnings.push(format!(
                            "Dropped artifact attachment '{spec}': exceeds max size ({} MB)",
                            mail_config.max_attachment_mb
                        ));
                        continue;
                    }
                    total_bytes = total_bytes.saturating_add(size);
                    kept.push(Value::String(spec.to_owned()));
                }
                Ok(None) | Err(_) => {
                    warnings.push(format!("Dropped missing artifact attachment '{spec}'"));
                }
            }
            continue;
        }

        let Some(rec) = schema_ctx.handles.get(spec) else {
            if state.user_attachments.iter().any(|ua| ua == spec) {
                kept.push(Value::String(spec.to_owned()));
            } else {
                warnings.push(format!("Dropped unknown attachment handle '{spec}'"));
            }
            continue;
        };
        if rec.is_dir {
            warnings.push(format!(
                "Dropped directory attachment candidate '{}' ({spec})",
                rec.name
            ));
            continue;
        }
        let abs = match roots.resolve_read(&rec.path) {
            Ok(p) => p,
            Err(e) => {
                warnings.push(format!(
                    "Dropped attachment '{}' ({spec}): {}",
                    rec.name, e.message
                ));
                continue;
            }
        };
        let meta = match std::fs::metadata(&abs) {
            Ok(m) if !m.is_dir() => m,
            Ok(_) => {
                warnings.push(format!(
                    "Dropped directory attachment '{}' ({spec})",
                    rec.name
                ));
                continue;
            }
            Err(e) => {
                warnings.push(format!(
                    "Dropped unreadable attachment '{}' ({spec}): {e}",
                    rec.name
                ));
                continue;
            }
        };
        let ext = abs
            .extension()
            .and_then(|s| s.to_str())
            .map(|s| s.to_ascii_lowercase())
            .unwrap_or_default();
        if !ALLOWED_ATTACHMENT_EXTENSIONS.contains(&ext.as_str()) {
            warnings.push(format!(
                "Dropped attachment '{}' ({spec}): disallowed extension",
                rec.name
            ));
            continue;
        }
        if total_bytes.saturating_add(meta.len()) > max_bytes {
            warnings.push(format!(
                "Dropped attachment '{}' ({spec}): exceeds max size ({} MB)",
                rec.name, mail_config.max_attachment_mb
            ));
            continue;
        }
        total_bytes = total_bytes.saturating_add(meta.len());
        kept.push(Value::String(spec.to_owned()));
    }

    obj.insert("attachments".into(), Value::Array(kept));
    warnings
}

fn build_fill_context_summary(
    step: &crate::ring::recipe::RecipeStepDef,
    inst_prefix: &str,
    is_planner: bool,
    schema_ctx: &SchemaCtx,
    state: &RunState,
) -> String {
    let scoped_outputs = instance_step_outputs(&state.step_outputs, inst_prefix);
    let is_email_draft = step.tool == "email_draft";
    let mut out = String::new();
    let mut printed_handles = false;
    let mut printed_facts = false;

    for ctx_item in &step.context {
        if ctx_item == "facts" {
            if !state.facts.is_empty() {
                printed_facts = true;
                out.push_str("facts (use {{name}} placeholders; never invent numbers):\n");
                for (k, v) in &state.facts {
                    out.push_str(&format!("  {k} = {v}\n"));
                }
            }
            continue;
        }
        if is_email_draft
            && (ctx_item.ends_with(".files")
                || ctx_item.ends_with(".entries")
                || ctx_item.ends_with(".text"))
        {
            // Never expose raw file paths or extracted document contents to email_draft; candidates are listed below as id + name + size.
            continue;
        }
        if let Some((step_id, key)) = ctx_item.split_once('.') {
            if let Some(step_val) = scoped_outputs.get(step_id) {
                if let Some(sub) = step_val.get(key) {
                    if let Some(arr) = sub.as_array() {
                        if let Some(formatted) = format_file_context_lines(arr) {
                            printed_handles = true;
                            out.push_str(&format!("{ctx_item}:\n{formatted}"));
                            continue;
                        }
                    }
                    let wrapped = wrap_untrusted_context_value(sub);
                    let s = serde_json::to_string(&wrapped).unwrap_or_default();
                    let clipped: String = s.chars().take(3000).collect();
                    out.push_str(&format!("{ctx_item}: {clipped}\n"));
                }
            }
        } else if let Some(step_val) = scoped_outputs.get(ctx_item) {
            let wrapped = wrap_untrusted_context_value(step_val);
            let s = serde_json::to_string(&wrapped).unwrap_or_default();
            let clipped: String = s.chars().take(3000).collect();
            out.push_str(&format!("{ctx_item}: {clipped}\n"));
        }
    }

    if !printed_facts && is_planner && !state.facts.is_empty() {
        out.push_str("facts (use {{name}} placeholders; never invent numbers):\n");
        for (k, v) in &state.facts {
            out.push_str(&format!("  {k} = {v}\n"));
        }
    }

    let wants_handles = out.is_empty()
        || is_planner
        || step
            .fill
            .iter()
            .any(|f| matches!(f.as_str(), "attachments" | "files" | "file"));
    if (!printed_handles || is_email_draft) && wants_handles && !schema_ctx.handles.is_empty() {
        let mut header_written = false;
        for (h, rec) in &schema_ctx.handles {
            if is_email_draft && rec.is_dir {
                continue;
            }
            if !header_written {
                out.push_str("Available files:\n");
                header_written = true;
            }
            let line = if is_email_draft {
                format!("  {h}: {} ({} bytes)\n", rec.name, rec.size)
            } else {
                format!("  {h}: {} ({})\n", rec.name, rec.path)
            };
            if out.chars().count() + line.chars().count() > 8000 {
                break;
            }
            out.push_str(&line);
        }
    }
    if (is_planner || step.tool == "copy_files" || step.fill.iter().any(|f| f == "attachments"))
        && !state.run_artifacts.is_empty()
    {
        out.push_str("Created artifacts:\n");
        for art in &state.run_artifacts {
            let handle = if art.starts_with("artifact:/") {
                art.clone()
            } else {
                format!("artifact:/{art}")
            };
            if is_email_draft {
                let (name, size) = artifact_summary_info(state, art);
                out.push_str(&format!("  {handle}: {name} ({size} bytes)\n"));
            } else {
                out.push_str(&format!("  {handle}\n"));
            }
        }
    }
    if (is_planner || step.fill.iter().any(|f| f == "table")) && !schema_ctx.tables.is_empty() {
        out.push_str("Available tables:\n");
        for (tid, tbl) in &schema_ctx.tables {
            out.push_str(&format!(
                "  {tid}: {} ({} rows, source={})\n",
                tbl.name,
                tbl.rows.len(),
                tbl.source
            ));
        }
    }
    out
}

fn push_unique_recipient(list: &mut Vec<String>, addr: &str) -> bool {
    let trimmed = addr.trim();
    if trimmed.is_empty() || list.iter().any(|r| r.eq_ignore_ascii_case(trimmed)) {
        return false;
    }
    list.push(trimmed.to_owned());
    true
}

fn risk_for_tier(tier: Tier) -> &'static str {
    match tier {
        Tier::None | Tier::Safe => "low",
        Tier::Confirm => "medium",
        Tier::Strict => "high",
    }
}

fn since_enum_to_date(val: &str) -> Option<String> {
    let days = match val {
        "today" => 0,
        "yesterday" => 1,
        "this_week" => 7,
        "last_week" => 7,
        "this_month" => 30,
        _ => return None,
    };
    let d = Local::now().date_naive() - ChronoDuration::days(days);
    Some(d.format("%Y-%m-%d").to_string())
}

fn relaxed_file_search_candidates(args: &Value) -> Vec<Value> {
    let orig = args
        .get("name_contains")
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .trim();
    if orig.is_empty() || orig.split_whitespace().nth(1).is_none() {
        return Vec::new();
    }
    let has_types = args
        .get("types")
        .and_then(|v| v.as_array())
        .is_some_and(|a| !a.is_empty());
    let mut inferred_type: Option<&'static str> = None;
    let mut tokens: Vec<&str> = Vec::new();
    for word in orig.split_whitespace() {
        let lower = word.to_ascii_lowercase();
        let mapped_type = match lower.as_str() {
            "spreadsheet" | "spreadsheets" | "excel" | "xlsx" => Some("xlsx"),
            "pdf" | "pdfs" => Some("pdf"),
            "word" | "doc" | "docx" | "document" | "documents" => Some("docx"),
            "presentation" | "slides" | "deck" | "pptx" => Some("pptx"),
            "csv" => Some("csv"),
            "image" | "photo" | "picture" | "png" | "jpg" | "jpeg" => Some("image"),
            "text" | "txt" => Some("txt"),
            _ => None,
        };
        if let Some(t) = mapped_type {
            if !has_types && inferred_type.is_none() {
                inferred_type = Some(t);
            }
            continue;
        }
        if matches!(
            lower.as_str(),
            "the" | "a" | "an" | "file" | "files" | "my" | "in" | "from"
        ) {
            continue;
        }
        tokens.push(word);
    }
    if tokens.is_empty() && inferred_type.is_none() {
        return Vec::new();
    }

    let make_candidate = |nc: String| -> Value {
        let mut next = args.clone();
        if let Some(obj) = next.as_object_mut() {
            if nc.is_empty() {
                obj.remove("name_contains");
            } else {
                obj.insert("name_contains".into(), Value::String(nc));
            }
            if !has_types {
                if let Some(t) = inferred_type {
                    obj.insert("types".into(), json!([t]));
                }
            }
        }
        next
    };

    let mut out = Vec::new();
    out.push(make_candidate(tokens.join("_")));
    if tokens.len() >= 2 {
        out.push(make_candidate(tokens[0].to_owned()));
    }
    out
}

impl RingRuntime {
    fn emit_thinking(&self, run_id: &str, step_id: &str, phase: &str, text: &str) {
        let capped = redact_string_capped(text, 240);
        if capped.trim().is_empty() {
            return;
        }
        self.broadcast(
            run_id,
            RingEvent {
                seq: 0,
                ts: now_utc_rfc3339(),
                run_id: run_id.to_owned(),
                event: "thinking".into(),
                data: json!({
                    "run_id": run_id,
                    "step_id": step_id,
                    "phase": phase,
                    "text": capped,
                }),
            },
        );
    }

    #[allow(clippy::too_many_arguments)]
    fn emit_agent_thought(
        &self,
        run_id: &str,
        delegation_id: &str,
        parent_step_id: &str,
        agent_path: &[String],
        step_id: &str,
        phase: &str,
        text: &str,
        tokens_used: u32,
    ) {
        let capped = redact_string_capped(text, 240);
        if capped.trim().is_empty() {
            return;
        }
        self.emit_thinking(run_id, step_id, phase, &capped);
        self.broadcast(
            run_id,
            RingEvent {
                seq: 0,
                ts: now_utc_rfc3339(),
                run_id: run_id.to_owned(),
                event: "agent_thought".into(),
                data: json!({
                    "run_id": run_id,
                    "delegation_id": delegation_id,
                    "parent_step_id": parent_step_id,
                    "agent_path": agent_path,
                    "step_id": step_id,
                    "phase": phase,
                    "text": capped,
                    "tokens_used": tokens_used,
                }),
            },
        );
    }

    fn maybe_emit_missing_contact(
        &self,
        run_id: &str,
        slot_name: &str,
        sdef: &SlotDef,
        missing_msg: Option<&str>,
    ) {
        if let Some(msg) = missing_msg {
            if matches!(sdef.slot_type.as_str(), "contact" | "contact_list") {
                let _ = self.emit_persisted(
                    run_id,
                    "missing_input",
                    json!({
                        "run_id": run_id,
                        "kind": "contact",
                        "slot": slot_name,
                        "message": msg,
                    }),
                );
            }
        }
    }

    async fn persist_read_document_thread_doc(
        &self,
        user_id: &str,
        thread_id: &str,
        vpath_str: &str,
        tool_value: &Value,
        tainted: bool,
        allow_vision: bool,
    ) {
        let Ok(vp) = self.roots.parse(vpath_str) else {
            return;
        };
        let name = vp.file_name().unwrap_or(vpath_str).to_owned();
        let kind = tool_value
            .get("kind")
            .and_then(|v| v.as_str())
            .unwrap_or("txt")
            .to_owned();

        let bytes_opt = self.host.read(&vp, 20 * 1024 * 1024).await.ok();
        let sha256 = match self.host.hash(&vp).await {
            Ok(h) if !h.is_empty() => h,
            _ => match bytes_opt.as_deref() {
                Some(b) => hex::encode(Sha256::digest(b)),
                None => return,
            },
        };
        let extracted_text =
            if let (Some(bytes), Some(extractor)) = (bytes_opt, self.extractor.as_deref()) {
                match extractor
                    .extract_for_agent(bytes, &name, allow_vision)
                    .await
                {
                    Ok(doc) => doc.pages.join("\n\n"),
                    Err(_) => tool_value
                        .get("text")
                        .and_then(|v| v.as_str())
                        .map(strip_evidence_fences)
                        .unwrap_or_default(),
                }
            } else {
                tool_value
                    .get("text")
                    .and_then(|v| v.as_str())
                    .map(strip_evidence_fences)
                    .unwrap_or_default()
            };

        let _ = self.store.upsert_thread_doc(&UpsertThreadDocInput {
            thread_id,
            user_id,
            vpath: vp.as_str(),
            name: &name,
            kind: &kind,
            role: "read",
            sha256: &sha256,
            extracted_text: &extracted_text,
            tainted,
        });
    }

    pub fn apply_checkpoint_to_thread(
        &self,
        thread_id: &str,
        checkpoint: &ThreadCheckpoint,
    ) -> RingResult<()> {
        self.store
            .update_thread_compaction(thread_id, &checkpoint.to_markdown())
    }

    pub async fn render_thread_context_note(
        &self,
        user_id: &str,
        thread_id: &str,
        current_run_id: &str,
    ) -> RingResult<Option<String>> {
        let ctx = self
            .hydrate_thread_context(user_id, Some(thread_id), current_run_id)
            .await?;
        Ok(ctx.note)
    }

    pub async fn maybe_capture_thread_memory(
        &self,
        user_id: &str,
        thread_id: &str,
        bot_id: Option<&str>,
        idle_secs: i64,
        closing: bool,
        cap_chars: usize,
    ) -> RingResult<Vec<MemoryV2WriteResult>> {
        self.maybe_capture_thread_memory_with_pending(
            user_id, thread_id, bot_id, idle_secs, closing, cap_chars, None,
        )
        .await
    }

    #[allow(clippy::too_many_arguments)]
    async fn maybe_capture_thread_memory_with_pending(
        &self,
        user_id: &str,
        thread_id: &str,
        bot_id: Option<&str>,
        idle_secs: i64,
        closing: bool,
        cap_chars: usize,
        pending_completed: Option<(&str, &str, &str, &RunState)>,
    ) -> RingResult<Vec<MemoryV2WriteResult>> {
        maybe_capture_thread_memory_parts(
            &self.store,
            self.llm.as_ref(),
            Some(self),
            user_id,
            thread_id,
            bot_id,
            idle_secs,
            closing,
            cap_chars,
            pending_completed,
        )
        .await
    }

    pub async fn close_thread(
        &self,
        user_id: &str,
        thread_id: &str,
        bot_id: Option<&str>,
    ) -> RingResult<Vec<MemoryV2WriteResult>> {
        let cap_chars = self.coworker_cap_for_bot(bot_id);
        self.maybe_capture_thread_memory(user_id, thread_id, bot_id, 0, true, cap_chars)
            .await
    }

    pub async fn sweep_idle_memory_captures(&self, now_rfc3339: &str) -> RingResult<usize> {
        sweep_idle_memory_captures_parts(
            &self.store,
            self.llm.as_ref(),
            &self.personas,
            now_rfc3339,
        )
        .await
    }

    pub async fn run_maintenance_tick(
        self: &Arc<Self>,
        now_rfc3339: &str,
    ) -> RingResult<(usize, usize, usize)> {
        let res = run_maintenance_tick_parts(
            &self.store,
            self.llm.as_ref(),
            Some(&self.approvals),
            &self.personas,
            now_rfc3339,
        )
        .await?;
        let _ = self.tick_routines(now_rfc3339).await?;
        Ok(res)
    }

    async fn hydrate_thread_context(
        &self,
        user_id: &str,
        thread_id: Option<&str>,
        current_run_id: &str,
    ) -> RingResult<HydratedThreadContext> {
        let Some(tid) = thread_id else {
            return Ok(HydratedThreadContext::default());
        };
        let Some(detail) = self.store.get_thread_detail(user_id, tid)? else {
            return Ok(HydratedThreadContext::default());
        };
        let mut lines = Vec::new();
        let comp = detail.thread.compacted_summary.trim();
        if !comp.is_empty() {
            lines.push(redact_string_capped(comp, CHECKPOINT_TOTAL_CAP_CHARS));
        }
        // Unfinished turns stay in the history: "try again" is meaningless without them.
        let mut turns: Vec<(String, String)> = detail
            .runs
            .iter()
            .rev()
            .filter(|r| r.run_id != current_run_id)
            .filter_map(|r| {
                let answer = redact_string_capped(r.summary.as_deref()?, 1500);
                let answer = match r.status {
                    RunStatus::Completed => answer,
                    RunStatus::Partial | RunStatus::Failed => {
                        format!("(I could not finish this.) {answer}")
                    }
                    RunStatus::Cancelled => "(The user stopped this.)".to_owned(),
                    _ => return None,
                };
                Some((redact_string_capped(&r.prompt, 1200), answer))
            })
            .take(LOOP_HISTORY_TURNS)
            .collect();
        turns.reverse();
        let last_calls: Vec<ToolCall> = detail
            .runs
            .iter()
            .rev()
            .find(|r| r.run_id != current_run_id)
            .and_then(|r| r.plan_json.as_deref())
            .and_then(|raw| serde_json::from_str::<Plan>(raw).ok())
            .map(|plan| plan.steps)
            .unwrap_or_default()
            .into_iter()
            .filter(|step| step.status == StepStatus::Done && step.effect == Effect::Read)
            .filter(|step| step.args.to_string().len() <= 400)
            .map(|step| ToolCall {
                id: generate_prefixed_id("tc_", 12),
                name: step.tool,
                arguments: redact_value(&step.args).sanitized,
            })
            .collect();
        let mut background = String::new();
        if !comp.is_empty() && detail.runs.len() > LOOP_HISTORY_TURNS {
            background = format!(
                "Earlier in this conversation:\n{}\n",
                redact_string_capped(comp, CHECKPOINT_TOTAL_CAP_CHARS)
            );
        }
        // Keep the last 2 completed exchanges verbatim per PLAN P3.3.
        let prior: Vec<&RunRow> = detail
            .runs
            .iter()
            .filter(|r| r.run_id != current_run_id && r.status == RunStatus::Completed)
            .rev()
            .take(2)
            .collect();
        for r in prior.into_iter().rev() {
            let q = redact_string_capped(&r.prompt, 4000);
            let a = r
                .summary
                .as_deref()
                .map(|s| redact_string_capped(s, 4000))
                .unwrap_or_default();
            lines.push(format!(
                "Turn {}: User: {} | Assistant: {}",
                r.turn_index + 1,
                q,
                a
            ));
        }

        let stored_docs = self
            .store
            .list_thread_docs(user_id, tid)
            .unwrap_or_default();
        let mut seen_vpaths = HashSet::new();
        let mut fresh_docs = Vec::new();
        for doc in stored_docs {
            if !seen_vpaths.insert(doc.vpath.clone()) {
                continue;
            }
            if let Ok(vp) = self.roots.parse(&doc.vpath) {
                if let Ok(cur_sha) = self.host.hash(&vp).await {
                    if cur_sha == doc.sha256 {
                        fresh_docs.push(doc);
                    }
                }
            }
        }

        let mut note_parts = Vec::new();
        if !lines.is_empty() {
            let body = redact_string_capped(&lines.join("\n"), 4096);
            note_parts.push(format!("\nPrior conversation context:\n{body}\n"));
        }
        let mut raw_doc_evidence = String::new();
        if !fresh_docs.is_empty() {
            let mut docs_block = String::from(
                "\n<thread_documents>\nAnswer from these thread documents first without searching disk again, unless the file hash changed or the user names a different file.\n",
            );
            // About a third of the 8192-token window; the coworker can re-read the rest.
            let mut remaining = 9_000usize;
            for doc in &fresh_docs {
                if remaining == 0 {
                    break;
                }
                let clipped: String = doc.extracted_text.chars().take(remaining).collect();
                remaining = remaining.saturating_sub(clipped.chars().count());
                let wrapped = wrap_evidence(&clipped);
                docs_block.push_str(&format!(
                    "Document {} ({}, kind={}):\n{}\n",
                    doc.name, doc.vpath, doc.kind, wrapped
                ));
                raw_doc_evidence.push_str(&clipped);
                raw_doc_evidence.push('\n');
            }
            docs_block.push_str("</thread_documents>\n");
            background.push_str(&docs_block);
            note_parts.push(docs_block);
        }

        Ok(HydratedThreadContext {
            note: (!note_parts.is_empty()).then(|| note_parts.join("")),
            docs: fresh_docs,
            raw_doc_evidence,
            turns,
            last_calls,
            background,
        })
    }

    fn coworker_cap_for_bot(&self, bot_id: Option<&str>) -> usize {
        coworker_cap_for_personas(&self.personas, bot_id)
    }

    /// Resolve which specialist persona should answer a direct chat turn.
    /// Honors an explicitly selected valid `req_bot_id` first; falls back to
    /// explicit-delegation text matches, then `"lead"`.
    fn resolve_chat_bot_id(
        personas: &[RingBotPersona],
        req_bot_id: Option<&str>,
        prompt: &str,
    ) -> String {
        if let Some(selected) = req_bot_id
            .map(str::trim)
            .filter(|b| !b.is_empty() && *b != "lead")
        {
            if personas.iter().any(|p| p.id == selected) {
                return selected.to_owned();
            }
        }
        if let Some((bid, _)) = match_explicit_delegation(prompt, personas) {
            return bid;
        }
        "lead".to_owned()
    }

    fn contains_bounded_word(haystack: &str, needle: &str) -> bool {
        haystack.match_indices(needle).any(|(idx, _)| {
            let before_ok = idx == 0
                || !haystack[..idx]
                    .chars()
                    .next_back()
                    .is_some_and(|c| c.is_alphanumeric());
            let end = idx + needle.len();
            let after_ok = end == haystack.len()
                || !haystack[end..]
                    .chars()
                    .next()
                    .is_some_and(|c| c.is_alphanumeric());
            before_ok && after_ok
        })
    }

    /// True when the prompt genuinely calls for file/doc/vault/company/calculation
    /// tooling (delegate via `ask_agent`); pure conceptual/analytical/advisory
    /// questions return false so the specialist answers directly instead of
    /// hitting constrained micro-planner `cannot_do` fallbacks.
    fn prompt_calls_for_specialist_tools(prompt: &str) -> bool {
        const EXT_SIGNALS: &[&str] = &[
            ".csv", ".xlsx", ".docx", ".pptx", ".pdf", ".md", ".txt", ".log",
        ];
        const PHRASE_SIGNALS: &[&str] = &[
            "list files",
            "list all files",
            "list directory",
            "list folder",
            "run diagnostics",
            "run the diagnostics",
            "run check",
        ];
        const WORD_SIGNALS: &[&str] = &[
            "file",
            "files",
            "document",
            "documents",
            "spreadsheet",
            "workbook",
            "table",
            "chart",
            "graph",
            "calculate",
            "calculation",
            "compute",
            "verify",
            "check",
            "search",
            "find",
            "diagnostics",
            "diagnostic",
            "extract",
            "email",
            "mail",
            "send",
            "folder",
            "directory",
            "upload",
            "attach",
            "download",
            "compare",
            "summarize",
            "summary",
            "draft",
            "memo",
            "report",
            "invoice",
            "receipt",
            "vault",
            "workspace",
        ];
        const CAPABILITY_PHRASES: &[&str] = &[
            "what kinds of",
            "what types of",
            "what files can",
            "what tasks can",
            "what can you",
            "what can it",
            "explain what",
            "describe what",
            "how can you",
            "tell me what",
        ];
        const ROOT_WORDS: &[&str] = &["downloads", "documents", "desktop"];
        let lower = prompt.to_ascii_lowercase();
        let has_path = lower.contains(":/")
            || lower.contains(":\\")
            || lower.contains("./")
            || lower.contains("../");
        let has_root_target = ROOT_WORDS
            .iter()
            .any(|r| Self::contains_bounded_word(&lower, r));
        if EXT_SIGNALS.iter().any(|e| lower.contains(e))
            || PHRASE_SIGNALS.iter().any(|p| lower.contains(p))
            || has_path
            || has_root_target
        {
            return true;
        }
        if CAPABILITY_PHRASES.iter().any(|c| lower.contains(c)) {
            return false;
        }
        WORD_SIGNALS
            .iter()
            .any(|sig| Self::contains_bounded_word(&lower, sig))
    }

    /// Numeral verification only runs when external evidence exists; with no
    /// facts, step outputs, thread docs, or KB hits the prose is ungrounded Q&A
    /// and must NOT be rewritten into the canned fallback.
    fn should_verify_numerals(
        has_facts: bool,
        has_step_outputs: bool,
        has_extra_evidence: bool,
    ) -> bool {
        has_facts || has_step_outputs || has_extra_evidence
    }

    fn infer_active_bot_id(&self, prompt: &str, candidates: &[String]) -> String {
        if let Some((bid, _)) = match_explicit_delegation(prompt, &self.personas) {
            return bid;
        }
        if let Some(first_rid) = candidates.first() {
            if let Some(agent) = self
                .recipes
                .iter()
                .find(|r| &r.id == first_rid)
                .and_then(|r| r.steps.first())
                .and_then(|s| s.agent.as_deref())
                .filter(|a| !a.is_empty())
            {
                return agent.to_owned();
            }
        }
        "lead".to_owned()
    }

    fn load_prompt_memory(
        &self,
        user_id: &str,
        bot_id: Option<&str>,
        prompt: &str,
    ) -> RingResult<(String, Option<String>)> {
        let cap = self.coworker_cap_for_bot(bot_id);
        let mut section =
            build_memory_section_for_prompt(&self.store, user_id, bot_id, prompt, cap)?;
        let profiles = retrieve_top_profile_rows(&self.store, user_id, prompt, 4)?;
        let prof_section = format_profile_prompt_section(&profiles);
        if !prof_section.is_empty() {
            section.push_str(&prof_section);
        }
        let legacy_mems =
            retrieve_top_memory_rows_for_bot(&self.store, user_id, bot_id, prompt, 5)?;
        let preferred_dest = matching_project_folder_dest(&legacy_mems, prompt, &self.roots);
        Ok((section, preferred_dest))
    }

    /// Pinned Phase-1 slots only ever consume untainted matching `project_folder` defaults
    /// (`C5-09`: arbitrary saved `fact`/`preference` memory rows are excluded) alongside
    /// trusted overlapping rows from the user's `ring_contacts` address book.
    fn load_pinned_slot_memory(
        &self,
        user_id: &str,
        bot_id: Option<&str>,
        prompt: &str,
    ) -> RingResult<(Option<String>, Option<String>)> {
        let mems: Vec<(String, String, String)> =
            retrieve_top_memory_rows_for_bot(&self.store, user_id, bot_id, prompt, 5)?
                .into_iter()
                .filter(|(kind, _, _)| kind == "project_folder")
                .collect();
        let mut section = format_memory_prompt_section(&mems);
        if let Ok(contacts) = crate::ring::memory::lookup_contacts(&self.store, user_id, prompt, 5)
        {
            for m in contacts {
                let role_note = if m.contact.role.trim().is_empty() {
                    String::new()
                } else {
                    format!(" (role: {})", m.contact.role.trim())
                };
                section.push_str(&format!(
                    "- [contact] {} <{}>{role_note}\n",
                    m.contact.name, m.contact.email
                ));
            }
        }
        let preferred_dest = matching_project_folder_dest(&mems, prompt, &self.roots);
        Ok(((!section.is_empty()).then_some(section), preferred_dest))
    }

    #[allow(clippy::too_many_arguments)]
    async fn call_verified_prose(
        &self,
        run_id: &str,
        step_id: &str,
        user_prompt: &str,
        context_text: &str,
        evidence: &str,
        memory_section: Option<&str>,
        persona_opt: Option<&RingBotPersona>,
        verify_numerals: bool,
        state: &mut RunState,
    ) -> RingResult<String> {
        let facts = state.facts.clone();
        let mut feedback: Option<String> = None;
        let mut final_text = String::new();
        let mut final_report = VerifierReport {
            ok: true,
            unsupported: Vec::new(),
        };
        let now_local = Local::now().format("%Y-%m-%d %H:%M").to_string();
        let active_persona = persona_opt.or_else(|| self.personas.iter().find(|p| p.id == "lead"));

        for attempt in 0..2 {
            let (tok_tx, mut tok_rx) = mpsc::unbounded_channel::<String>();
            let run_llm = self.llm_for_run(run_id);
            let layout = ProsePromptLayout {
                persona: active_persona,
                glossary: self.domain_glossary.as_ref(),
                memory_section,
                now_local: Some(&now_local),
            };
            let raw_res = {
                let mut call_fut = std::pin::pin!(call_prose_with_layout(
                    run_llm.as_ref(),
                    user_prompt,
                    &facts,
                    context_text,
                    feedback.as_deref(),
                    Some(&layout),
                    tok_tx,
                    &mut state.model_calls,
                    &mut state.model_used,
                ));
                let mut rx_open = true;
                let mut emitted_checking = false;
                loop {
                    tokio::select! {
                        res = &mut call_fut => break res,
                        maybe_tok = tok_rx.recv(), if rx_open => {
                            match maybe_tok {
                                Some(delta) if !delta.is_empty() => {
                                    if verify_numerals {
                                        if !emitted_checking {
                                            emitted_checking = true;
                                            let _ = self.emit_persisted(
                                                run_id,
                                                "thinking",
                                                json!({
                                                    "run_id": run_id,
                                                    "step_id": step_id,
                                                    "text": "Checking figures against your files…",
                                                }),
                                            );
                                        }
                                    } else {
                                        self.broadcast(
                                            run_id,
                                            RingEvent {
                                                seq: 0,
                                                ts: now_utc_rfc3339(),
                                                run_id: run_id.to_owned(),
                                                event: "token".into(),
                                                data: json!({
                                                    "run_id": run_id,
                                                    "delta": delta,
                                                    "step_id": step_id,
                                                    "draft": true,
                                                    "verified": false,
                                                }),
                                            },
                                        );
                                    }
                                }
                                Some(_) => {}
                                None => rx_open = false,
                            }
                        }
                    }
                }
            };
            while let Ok(delta) = tok_rx.try_recv() {
                if !verify_numerals && !delta.is_empty() {
                    self.broadcast(
                        run_id,
                        RingEvent {
                            seq: 0,
                            ts: now_utc_rfc3339(),
                            run_id: run_id.to_owned(),
                            event: "token".into(),
                            data: json!({
                                "run_id": run_id,
                                "delta": delta,
                                "step_id": step_id,
                                "draft": true,
                                "verified": false,
                            }),
                        },
                    );
                }
            }
            let (raw, usage_opt) = raw_res?;
            if let Some(u) = usage_opt {
                state.prompt_tokens = state.prompt_tokens.saturating_add(u.prompt_tokens as u64);
                state.completion_tokens = state
                    .completion_tokens
                    .saturating_add(u.completion_tokens as u64);
            }

            match substitute_facts(&raw, &facts) {
                Ok(substituted) => {
                    if !verify_numerals {
                        // No external evidence: ungrounded Q&A must NOT be rewritten
                        // into the canned fallback. Accept verbatim, report clean.
                        final_text = substituted;
                        final_report = VerifierReport {
                            ok: true,
                            unsupported: Vec::new(),
                        };
                        break;
                    }
                    let report = check_numerals_with_prompt(&substituted, evidence, user_prompt);
                    if report.ok {
                        final_text = substituted;
                        final_report = report;
                        break;
                    }
                    if attempt == 0 {
                        let bad_list: Vec<&str> =
                            report.unsupported.iter().map(|c| c.text.as_str()).collect();
                        feedback = Some(format!(
                            "Your draft cited unverified numeral(s): {}. Use only {{{{fact_name}}}} placeholders or figures explicitly in tool results.",
                            bad_list.join(", ")
                        ));
                        // Signal the retry immediately so clients can reset the
                        // draft stream instead of mashing both drafts together.
                        let _ = self.emit_persisted(
                            run_id,
                            "verifier",
                            json!({
                                "run_id": run_id,
                                "step_id": step_id,
                                "ok": false,
                                "unsupported": report.unsupported,
                            }),
                        );
                    } else {
                        final_text =
                            replace_unsupported_spans(&substituted, &report.unsupported);
                        final_report = report;
                    }
                }
                Err(e) => {
                    if attempt == 0 {
                        feedback = Some(format!(
                            "Unknown fact placeholder ({}). Use only declared fact names or verified figures.",
                            e.message
                        ));
                    } else {
                        final_text = UNVERIFIED_PROSE_FALLBACK.to_owned();
                        final_report = VerifierReport {
                            ok: false,
                            unsupported: vec![crate::ring::UnsupportedClaim {
                                text: e.message,
                                reason: "unknown fact placeholder".to_owned(),
                            }],
                        };
                    }
                }
            }
        }

        final_text = sanitize_internal_prose_phrases(&final_text);

        let _ = self.emit_persisted(
            run_id,
            "verifier",
            json!({
                "run_id": run_id,
                "step_id": step_id,
                "ok": final_report.ok,
                "unsupported": final_report.unsupported,
            }),
        );
        self.broadcast(
            run_id,
            RingEvent {
                seq: 0,
                ts: now_utc_rfc3339(),
                run_id: run_id.to_owned(),
                event: "token".into(),
                data: json!({
                    "run_id": run_id,
                    "delta": &final_text,
                    "step_id": step_id,
                    "draft": false,
                    "verified": final_report.ok,
                }),
            },
        );
        Ok(final_text)
    }
}

fn extract_rejected_catalogue_tool(msg: &str) -> Option<String> {
    let rest = msg.strip_prefix("tool '")?;
    let end = rest.find("' is not in allowed catalogue")?;
    let name = rest[..end].trim();
    (!name.is_empty()).then(|| name.to_owned())
}

fn format_deterministic_completed_summary(
    rendered_finishes: &[String],
    plan: &Plan,
    state: &RunState,
) -> String {
    let mut parts: Vec<String> = rendered_finishes
        .iter()
        .map(|s| s.trim().to_owned())
        .filter(|s| !s.is_empty())
        .collect();

    for step in &plan.steps {
        if step.status != StepStatus::Done {
            continue;
        }
        let Some(out) = state.step_outputs.get(&step.id) else {
            continue;
        };
        if let Some(raw_text) = out
            .get("text")
            .or_else(|| out.get("content"))
            .and_then(Value::as_str)
        {
            let cleaned: String = raw_text
                .lines()
                .map(str::trim)
                .filter(|line| !line.is_empty() && !line.starts_with("---"))
                .collect::<Vec<_>>()
                .join(" ")
                .chars()
                .take(500)
                .collect();
            if !cleaned.is_empty() {
                let source = out
                    .get("file")
                    .or_else(|| out.get("path"))
                    .and_then(Value::as_str)
                    .unwrap_or(&step.title);
                parts.push(format!("{source}: {cleaned}"));
                continue;
            }
        }
        if let Some(s) = out.get("summary").and_then(Value::as_str) {
            let trimmed = s.trim();
            if !trimmed.is_empty() && !parts.iter().any(|p| p.contains(trimmed)) {
                parts.push(trimmed.to_owned());
            }
        }
        if let Some(entries) = out.get("entries").and_then(Value::as_array) {
            let names: Vec<&str> = entries
                .iter()
                .take(8)
                .filter_map(|e| e.get("path").or_else(|| e.get("name")).and_then(Value::as_str))
                .collect();
            if !names.is_empty() {
                parts.push(format!("Files ({}): {}", entries.len(), names.join(", ")));
            }
        } else if let Some(files) = out.get("files").and_then(Value::as_array) {
            let names: Vec<&str> = files
                .iter()
                .take(8)
                .filter_map(|e| e.get("path").or_else(|| e.get("name")).and_then(Value::as_str))
                .collect();
            if !names.is_empty() {
                parts.push(format!("Matched ({}): {}", files.len(), names.join(", ")));
            }
        }
    }

    if !state.facts.is_empty() {
        let facts_line: Vec<String> = state
            .facts
            .iter()
            .take(8)
            .map(|(k, v)| format!("{k} = {v}"))
            .collect();
        parts.push(format!("Facts: {}", facts_line.join("; ")));
    }
    if !state.run_artifacts.is_empty() {
        let arts: Vec<String> = state
            .run_artifacts
            .iter()
            .take(4)
            .map(|id| format!("artifact:/{id}"))
            .collect();
        parts.push(format!("Artifacts: {}", arts.join(", ")));
    }

    if !parts.is_empty() {
        return parts.join("\n\n");
    }
    let titles: Vec<String> = plan
        .steps
        .iter()
        .filter(|s| s.status == StepStatus::Done)
        .map(|s| s.title.clone())
        .collect();
    if titles.is_empty() {
        "Completed.".to_owned()
    } else {
        format!("Completed: {}.", titles.join("; "))
    }
}

#[allow(clippy::too_many_arguments)]
async fn maybe_capture_thread_memory_parts(
    store: &RingStore,
    llm: &dyn AgentLlm,
    runtime_opt: Option<&RingRuntime>,
    user_id: &str,
    thread_id: &str,
    bot_id: Option<&str>,
    idle_secs: i64,
    closing: bool,
    cap_chars: usize,
    pending_completed: Option<(&str, &str, &str, &RunState)>,
) -> RingResult<Vec<MemoryV2WriteResult>> {
    let Some(detail) = store.get_thread_detail(user_id, thread_id)? else {
        return Ok(Vec::new());
    };
    let pending_run_id = pending_completed.map(|(rid, _, _, _)| rid);
    let mut user_msgs: Vec<String> = Vec::new();
    let mut assistant_msgs: Vec<String> = Vec::new();
    let mut completed_count = 0usize;
    let mut last_emit_run_id: Option<String> = None;
    let mut has_run_content_taint = false;

    for r in &detail.runs {
        if pending_run_id == Some(r.run_id.as_str()) {
            continue;
        }
        if r.status == RunStatus::Completed {
            completed_count += 1;
            user_msgs.push(r.prompt.clone());
            if let Some(ref s) = r.summary {
                assistant_msgs.push(s.clone());
            }
            last_emit_run_id = Some(r.run_id.clone());
            if r.state_json
                .as_deref()
                .and_then(|raw| serde_json::from_str::<RunState>(raw).ok())
                .is_some_and(|st| st.taint.iter().any(|t| t.level == TaintLevel::Content))
            {
                has_run_content_taint = true;
            }
        }
    }
    if let Some((rid, prompt, summary, st)) = pending_completed {
        completed_count += 1;
        user_msgs.push(prompt.to_owned());
        if !summary.is_empty() {
            assistant_msgs.push(summary.to_owned());
        }
        last_emit_run_id = Some(rid.to_owned());
        if st.taint.iter().any(|t| t.level == TaintLevel::Content) {
            has_run_content_taint = true;
        }
    }

    let (last_capture_turn, _) = store
        .get_thread_capture_state(user_id, thread_id)?
        .unwrap_or((0, None));
    let docs = store.list_thread_docs(user_id, thread_id).unwrap_or_default();
    let tainted = docs.iter().any(|d| d.tainted) || has_run_content_taint;

    if !should_run_memory_capture(&CaptureTriggerContext {
        total_completed_turns: completed_count,
        last_capture_turn,
        idle_secs,
        closing,
        tainted,
    }) {
        return Ok(Vec::new());
    }

    let written = run_memory_capture(
        store,
        llm,
        user_id,
        bot_id,
        thread_id,
        &user_msgs,
        &assistant_msgs,
        tainted,
        cap_chars,
    )
    .await?;
    let _ = store.record_thread_capture(thread_id, completed_count, &now_utc_rfc3339());
    if let Some(ref emit_rid) = last_emit_run_id {
        for item in &written {
            let line = item
                .item
                .get("value")
                .and_then(|v| v.as_str())
                .unwrap_or("");
            let payload = json!({
                "run_id": emit_rid,
                "user_id": user_id,
                "bot_id": bot_id,
                "op": "add",
                "line": line,
                "journal_id": &item.journal_id,
            });
            if let Some(rt) = runtime_opt {
                let _ = rt.emit_persisted(emit_rid, "memory_changed", payload);
            } else {
                let _ = store.append_event(emit_rid, "memory_changed", &payload);
            }
        }
    }
    Ok(written)
}

#[allow(clippy::too_many_arguments)]
async fn compact_and_flush_thread_parts(
    store: &RingStore,
    llm: &dyn AgentLlm,
    thread_id: &str,
    user_id: &str,
    run_id: &str,
    prompt: &str,
    summary: &str,
    completed: bool,
    state: &RunState,
) -> RingResult<()> {
    let Some(detail) = store.get_thread_detail(user_id, thread_id)? else {
        return Ok(());
    };
    let mut turns: Vec<(String, String)> = detail
        .runs
        .iter()
        .filter(|r| r.run_id != run_id && r.status == RunStatus::Completed)
        .map(|r| (r.prompt.clone(), r.summary.clone().unwrap_or_default()))
        .collect();
    turns.push((prompt.to_owned(), summary.to_owned()));
    let unverified: Vec<String> = state.remaining.iter().take(4).cloned().collect();
    let cp = if turns.len() >= 3 {
        generate_thread_checkpoint(
            llm,
            &turns,
            &detail.thread.compacted_summary,
            &unverified,
        )
        .await
    } else {
        deterministic_checkpoint_fallback(&turns, &detail.thread.compacted_summary, &unverified)
    };
    store.update_thread_compaction(thread_id, &cp.to_markdown())?;

    let has_content_taint = state
        .taint
        .iter()
        .any(|t| matches!(t.level, TaintLevel::Content));
    if completed && !has_content_taint {
        for (k, v) in state.facts.iter().take(4) {
            let _ = record_untainted_profile_signal(
                store,
                user_id,
                "preference",
                k,
                v,
                run_id,
                0.7,
                false,
            );
        }
    }
    Ok(())
}

fn coworker_cap_for_personas(personas: &[RingBotPersona], bot_id: Option<&str>) -> usize {
    let Some(bid) = bot_id.map(str::trim).filter(|s| !s.is_empty()) else {
        return DEFAULT_MEMORY_CAP_CHARS;
    };
    personas
        .iter()
        .find(|p| p.id == bid)
        .map(|p| p.memory_cap_chars)
        .filter(|&c| c > 0)
        .unwrap_or(DEFAULT_MEMORY_CAP_CHARS)
}

async fn sweep_idle_memory_captures_parts(
    store: &RingStore,
    llm: &dyn AgentLlm,
    personas: &[RingBotPersona],
    now_rfc3339: &str,
) -> RingResult<usize> {
    let now_dt = chrono::DateTime::parse_from_rfc3339(now_rfc3339)
        .map_err(|e| RingError::invalid_input(format!("invalid rfc3339 timestamp: {e}")))?
        .with_timezone(&Utc);
    let threads = store.list_threads_for_capture_sweep()?;
    let mut captured = 0usize;
    for (user_id, thread_id, last_capture_turn, thread_updated_at) in threads {
        let Some(detail) = store.get_thread_detail(&user_id, &thread_id)? else {
            continue;
        };
        let completed_runs: Vec<&RunRow> = detail
            .runs
            .iter()
            .filter(|r| r.status == RunStatus::Completed)
            .collect();
        let new_turns = completed_runs.len().saturating_sub(last_capture_turn);
        if new_turns < CAPTURE_IDLE_MIN_TURNS {
            continue;
        }
        let last_ts_str = completed_runs
            .last()
            .and_then(|r| r.finished_at.as_deref().or(Some(r.updated_at.as_str())))
            .unwrap_or(&thread_updated_at);
        let Ok(last_dt) = chrono::DateTime::parse_from_rfc3339(last_ts_str) else {
            continue;
        };
        let idle_secs = now_dt
            .signed_duration_since(last_dt.with_timezone(&Utc))
            .num_seconds()
            .max(0);
        if idle_secs < CAPTURE_IDLE_SECS {
            continue;
        }
        let docs = store
            .list_thread_docs(&user_id, &thread_id)
            .unwrap_or_default();
        let has_run_content_taint = completed_runs.iter().any(|r| {
            r.state_json
                .as_deref()
                .and_then(|raw| serde_json::from_str::<RunState>(raw).ok())
                .is_some_and(|st| st.taint.iter().any(|t| t.level == TaintLevel::Content))
        });
        let tainted = docs.iter().any(|d| d.tainted) || has_run_content_taint;
        if !should_run_memory_capture(&CaptureTriggerContext {
            total_completed_turns: completed_runs.len(),
            last_capture_turn,
            idle_secs,
            closing: false,
            tainted,
        }) {
            continue;
        }
        let user_msgs: Vec<String> = completed_runs.iter().map(|r| r.prompt.clone()).collect();
        let assistant_msgs: Vec<String> = completed_runs
            .iter()
            .filter_map(|r| r.summary.clone())
            .collect();
        let cap_chars = coworker_cap_for_personas(personas, Some("lead"));
        let written = run_memory_capture(
            store,
            llm,
            &user_id,
            Some("lead"),
            &thread_id,
            &user_msgs,
            &assistant_msgs,
            tainted,
            cap_chars,
        )
        .await?;
        let _ = store.record_thread_capture(&thread_id, completed_runs.len(), now_rfc3339);
        if !written.is_empty() {
            captured += 1;
        }
    }
    Ok(captured)
}

async fn run_maintenance_tick_parts(
    store: &RingStore,
    llm: &dyn AgentLlm,
    approvals: Option<&ApprovalHub>,
    personas: &[RingBotPersona],
    now_rfc3339: &str,
) -> RingResult<(usize, usize, usize)> {
    let expired = store.expire_due_cards(now_rfc3339)?;
    if let Some(hub) = approvals {
        for card in &expired {
            if let Some(ref aid) = card.approval_id {
                let _ = hub.resolve(aid, false);
            }
        }
    }
    let expired_cards = expired.len();
    let captures = sweep_idle_memory_captures_parts(store, llm, personas, now_rfc3339).await?;
    let mut tidied = 0usize;
    for uid in store.list_distinct_memory_users()? {
        let rep = store.tidy_memory(&uid, now_rfc3339)?;
        tidied += rep.expired_deleted + rep.duplicates_removed;
    }
    Ok((expired_cards, captures, tidied))
}

fn merge_facts_from_tool_value(val: &Value, facts: &mut BTreeMap<String, String>) {
    let Some(obj) = val.get("facts").and_then(|v| v.as_object()) else {
        return;
    };
    for (k, v) in obj {
        let s = match v {
            Value::String(s) => s.clone(),
            Value::Bool(b) => b.to_string(),
            Value::Number(n) => n.to_string(),
            _ => continue,
        };
        facts.insert(k.clone(), s);
    }
}

#[allow(clippy::too_many_arguments)]
async fn verify_or_retry_make_docx_args(
    llm: &dyn AgentLlm,
    step: &RecipeStepDef,
    schema_ctx: &SchemaCtx,
    prompt: &str,
    ctx_summary: &str,
    extra: &ExtraFillHandles,
    facts: &BTreeMap<String, String>,
    evidence: &str,
    rendered_args: &mut Value,
    model_calls: &mut usize,
    model_used: &mut String,
) -> VerifierReport {
    let report = substitute_and_check_docx_args(rendered_args, facts, evidence, false);
    if report.ok {
        return report;
    }
    let bad_list: Vec<&str> = report.unsupported.iter().map(|c| c.text.as_str()).collect();
    let retry_ctx = format!(
        "{ctx_summary}\n\nCorrection needed: previous draft contained unverified numeral(s): {}. Use only {{{{fact}}}} placeholders or exact figures from context.",
        bad_list.join(", ")
    );
    if let Ok(filled) = fill_args_with_run_handles(
        llm,
        step,
        schema_ctx,
        prompt,
        &retry_ctx,
        extra,
        model_calls,
        model_used,
    )
    .await
    {
        if let (Some(base), Some(new_obj)) = (rendered_args.as_object_mut(), filled.as_object()) {
            for (k, v) in new_obj {
                base.insert(k.clone(), v.clone());
            }
        }
    }
    substitute_and_check_docx_args(rendered_args, facts, evidence, true)
}

fn extract_placeholder_tokens(s: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut rest = s;
    while let Some(start) = rest.find("{{") {
        let after = &rest[start + 2..];
        if let Some(end) = after.find("}}") {
            out.push(rest[start..start + 2 + end + 2].to_owned());
            rest = &after[end + 2..];
        } else {
            out.push(rest[start..].to_owned());
            break;
        }
    }
    out
}

fn apply_docx_text_fields<F: FnMut(&mut String)>(args: &mut Value, mut f: F) {
    let Some(obj) = args.as_object_mut() else {
        return;
    };
    for key in ["title", "subtitle"] {
        if let Some(Value::String(s)) = obj.get_mut(key) {
            f(s);
        }
    }
    if let Some(Value::Array(secs)) = obj.get_mut("sections") {
        for sec in secs {
            if let Some(so) = sec.as_object_mut() {
                if let Some(Value::String(h)) = so.get_mut("heading") {
                    f(h);
                }
                if let Some(Value::Array(pars)) = so.get_mut("paragraphs") {
                    for p in pars {
                        if let Value::String(s) = p {
                            f(s);
                        }
                    }
                }
            }
        }
    }
}

fn substitute_and_check_docx_args(
    args: &mut Value,
    facts: &BTreeMap<String, String>,
    evidence: &str,
    sanitize_on_fail: bool,
) -> VerifierReport {
    let mut joined = String::new();
    let mut placeholder_errors: Vec<crate::ring::UnsupportedClaim> = Vec::new();
    apply_docx_text_fields(args, |s| {
        match substitute_facts(s, facts) {
            Ok(sub) => *s = sub,
            Err(e) => {
                let tokens = extract_placeholder_tokens(s);
                if tokens.is_empty() {
                    placeholder_errors.push(crate::ring::UnsupportedClaim {
                        text: s.clone(),
                        reason: e.message.clone(),
                    });
                } else {
                    for tok in tokens {
                        if substitute_facts(&tok, facts).is_err() {
                            placeholder_errors.push(crate::ring::UnsupportedClaim {
                                text: tok,
                                reason: e.message.clone(),
                            });
                        }
                    }
                }
            }
        }
        joined.push_str(s);
        joined.push('\n');
    });

    let mut report = check_numerals(&joined, evidence);
    report.unsupported.extend(placeholder_errors);
    report.ok = report.unsupported.is_empty();

    if !report.ok && sanitize_on_fail {
        apply_docx_text_fields(args, |s| {
            *s = replace_unsupported_sentences(s, &report.unsupported);
        });
    }
    report
}

fn build_plan_slots(
    instances: &[PlanInstanceMeta],
    slots_state: &BTreeMap<String, BTreeMap<String, Value>>,
    recipes: &[Recipe],
    adhoc_recipes: &BTreeMap<String, Recipe>,
    fallback_recipe_id: Option<&str>,
) -> BTreeMap<String, BTreeMap<String, PlanSlotInfo>> {
    let mut out = BTreeMap::new();
    for inst in instances {
        let rid = inst.recipe_id.as_deref().or_else(|| {
            if inst.prefix == "a" {
                fallback_recipe_id
            } else {
                None
            }
        });
        let rec = rid.and_then(|id| {
            recipes
                .iter()
                .find(|r| r.id == id)
                .or_else(|| adhoc_recipes.get(id))
        });
        let state_map = slots_state.get(&inst.prefix);
        let mut inst_slots = BTreeMap::new();
        if let Some(r) = rec {
            for (sname, sdef) in &r.slots {
                let val = state_map
                    .and_then(|m| m.get(sname))
                    .cloned()
                    .unwrap_or(Value::Null);
                inst_slots.insert(
                    sname.clone(),
                    PlanSlotInfo {
                        value: val,
                        pin: sdef.pin.clone(),
                        slot_type: sdef.slot_type.clone(),
                        required: sdef.required,
                    },
                );
            }
        }
        if let Some(m) = state_map {
            for (sname, val) in m {
                inst_slots
                    .entry(sname.clone())
                    .or_insert_with(|| PlanSlotInfo {
                        value: val.clone(),
                        pin: None,
                        slot_type: "string".to_owned(),
                        required: false,
                    });
            }
        }
        if !inst_slots.is_empty() {
            out.insert(inst.prefix.clone(), inst_slots);
        }
    }
    out
}

fn prompt_requests_delegation(prompt: &str, personas: &[RingBotPersona]) -> bool {
    if !parse_at_mentions(prompt, personas).is_empty()
        || match_explicit_delegation(prompt, personas).is_some()
    {
        return true;
    }
    let lower = prompt.to_ascii_lowercase();
    if lower.contains("coworker")
        || lower.contains("delegate")
        || lower.contains("hand off")
        || lower.contains("assign to")
    {
        return true;
    }
    for bot_id in eligible_delegation_bots(personas) {
        let spaced = bot_id.replace('-', " ").to_ascii_lowercase();
        let pname = personas
            .iter()
            .find(|p| p.id == bot_id)
            .map(|p| p.name.trim().to_ascii_lowercase())
            .unwrap_or_default();
        let matches_alias = [bot_id.to_ascii_lowercase(), spaced, pname]
            .into_iter()
            .filter(|a| !a.is_empty())
            .any(|alias| {
                lower.match_indices(&alias).any(|(idx, _)| {
                    let before_ok = idx == 0
                        || !lower[..idx]
                            .chars()
                            .next_back()
                            .is_some_and(|c| c.is_alphanumeric());
                    let end = idx + alias.len();
                    let after_ok = end == lower.len()
                        || !lower[end..]
                            .chars()
                            .next()
                            .is_some_and(|c| c.is_alphanumeric());
                    before_ok && after_ok
                })
            });
        if matches_alias {
            return true;
        }
    }
    false
}

fn should_use_direct_delegation(
    prompt: &str,
    personas: &[RingBotPersona],
    _recipes: &[Recipe],
) -> bool {
    let Some((first_bot, _)) = match_explicit_delegation(prompt, personas) else {
        return false;
    };
    if crate::ring::router::has_external_destination(prompt) {
        return false;
    }
    let lower = prompt.to_ascii_lowercase();
    for bot_id in eligible_delegation_bots(personas) {
        if bot_id == first_bot {
            continue;
        }
        let spaced = bot_id.replace('-', " ").to_ascii_lowercase();
        let pname = personas
            .iter()
            .find(|p| p.id == bot_id)
            .map(|p| p.name.trim().to_ascii_lowercase())
            .unwrap_or_default();
        let matches_alias = [bot_id.to_ascii_lowercase(), spaced, pname]
            .into_iter()
            .filter(|a| !a.is_empty())
            .any(|alias| {
                lower.match_indices(&alias).any(|(idx, _)| {
                    let before_ok = idx == 0
                        || !lower[..idx]
                            .chars()
                            .next_back()
                            .is_some_and(|c| c.is_alphanumeric());
                    let end = idx + alias.len();
                    let after_ok = end == lower.len()
                        || !lower[end..]
                            .chars()
                            .next()
                            .is_some_and(|c| c.is_alphanumeric());
                    before_ok && after_ok
                })
            });
        if matches_alias {
            return false;
        }
    }
    true
}

#[derive(Default)]
struct HydratedThreadContext {
    note: Option<String>,
    docs: Vec<ThreadDocRow>,
    raw_doc_evidence: String,
    /// Recent turns, oldest first, as (user, assistant).
    turns: Vec<(String, String)>,
    /// Tool calls that worked in the latest of `turns`, so "again, but for May" can reuse them.
    last_calls: Vec<ToolCall>,
    /// Older conversation summary and thread documents, without `turns`.
    background: String,
}

fn strip_evidence_fences(raw: &str) -> String {
    raw.lines()
        .filter(|l| {
            let t = l.trim();
            !t.starts_with("--- EVIDENCE DATA") && !t.starts_with("--- END EVIDENCE DATA")
        })
        .collect::<Vec<_>>()
        .join("\n")
        .trim()
        .to_owned()
}

/// Remove internal status/execution flags from JSON context before sending it to
/// prose synthesis so wording like `requires_review` cannot leak into replies.
fn sanitize_prose_context_value(val: &Value) -> Value {
    match val {
        Value::Object(map) => {
            let mut cleaned = serde_json::Map::new();
            for (k, v) in map {
                if matches!(
                    k.as_str(),
                    "requires_review"
                        | "taint_added"
                        | "duration_ms"
                        | "audit_seq"
                        | "journal_id"
                        | "ok"
                ) {
                    continue;
                }
                cleaned.insert(k.clone(), sanitize_prose_context_value(v));
            }
            Value::Object(cleaned)
        }
        Value::Array(arr) => Value::Array(arr.iter().map(sanitize_prose_context_value).collect()),
        other => other.clone(),
    }
}

/// Strip any internal review-flag phrases if emitted by the prose model despite system guidance.
fn sanitize_internal_prose_phrases(text: &str) -> String {
    let re_sentence = regex::Regex::new(
        r"(?i)(?:^|\s+)(?:(?:Note:\s*)?(?:this|the document|the file|it|this extraction|the output)\s+requires[_ ]review\.?|requires_review\s*(?::\s*(?:true|false))?\.?|flag(?:ged)?\s*(?:for|as)\s+requires[_ ]review\.?)",
    )
    .ok();
    let mut out = if let Some(re) = re_sentence {
        re.replace_all(text, " ").into_owned()
    } else {
        text.to_owned()
    };
    if let Ok(re_plain) = regex::Regex::new(r"(?i)\brequires[_ ]review\b") {
        out = re_plain.replace_all(&out, "").into_owned();
    }
    if let Ok(re_spaces) = regex::Regex::new(r"[ \t]{2,}") {
        out = re_spaces.replace_all(&out, " ").into_owned();
    }
    out.replace(" .", ".").trim().to_owned()
}

/// Return true when a follow-up prompt refers to document(s) already loaded and
/// hash-verified in the current thread without requesting writes, email, or a new disk search.
fn prompt_targets_fresh_thread_doc(prompt: &str, docs: &[ThreadDocRow]) -> bool {
    if docs.is_empty() {
        return false;
    }
    let lower = prompt.to_ascii_lowercase();
    if regex::Regex::new(
        r"\b(move|copy|rename|trash|delete|remove|archive|create|make|write|export|generate|send|email|draft|reply|save|remember|forget|undo|cancel|resume|rescan|re-scan|search|list\s+files|scan)\b",
    )
    .is_ok_and(|re| re.is_match(&lower))
    {
        return false;
    }
    if let Ok(re_ext) =
        regex::Regex::new(r"([a-z0-9_.\-]+\.(?:pdf|docx?|xlsx?|csv|txt|md|json|log|png|jpe?g))\b")
    {
        for cap in re_ext.captures_iter(&lower) {
            if let Some(m) = cap.get(1) {
                let mentioned = m.as_str();
                let matches_known = docs.iter().any(|d| {
                    let dn = d.name.to_ascii_lowercase();
                    dn == mentioned || dn.contains(mentioned)
                });
                if !matches_known {
                    return false;
                }
            }
        }
    }
    if let Ok(re_root) = regex::Regex::new(r"\b(desktop|downloads|documents|workspace):/") {
        if re_root.is_match(&lower)
            && !docs
                .iter()
                .any(|d| lower.contains(&d.vpath.to_ascii_lowercase()))
        {
            return false;
        }
    }
    docs.iter()
        .any(|d| lower.contains(&d.name.to_ascii_lowercase()))
        || regex::Regex::new(
            r"\b(pdf|doc|document|file|spreadsheet|xlsx|excel|sheet|csv|resume|bio|cv|invoice|report|it|this|that|above|more|else|detail|details|who|what|when|where|which|how|why|summarize|summarise|explain|tell)\b",
        )
        .is_ok_and(|re| re.is_match(&lower))
}

/// Thread documents enter the prompt, so their taint comes with them.
fn add_thread_doc_taint(thread: &HydratedThreadContext, state: &mut RunState) {
    for doc in thread.docs.iter().filter(|d| d.tainted) {
        state.taint.push(Taint {
            level: TaintLevel::Content,
            source: TaintSource::File,
            source_ref: doc.vpath.clone(),
            step_id: "thread_doc".to_owned(),
        });
    }
}

/// What a step is doing, in words a person can glance at ("Reading sales.csv").
/// The user asked for an action and the model only answered "shall I?".
fn only_asks_permission(task: &str, answer: &str) -> bool {
    const ACTIONS: &[&str] = &[
        "put", "move", "copy", "rename", "make", "create", "save", "delete",
    ];
    const ASKING: &[&str] = &[
        "please confirm",
        "shall i",
        "should i",
        "do you want me to",
        "would you like me to",
    ];
    let (task, answer) = (task.to_lowercase(), answer.to_lowercase());
    let is_action = |word: &str| ACTIONS.contains(&word);
    // "Move budget.txt to your Desktop?" is the request handed back as a question.
    let echoed = answer.lines().any(|line| {
        line.trim_end().ends_with('?')
            && line
                .split(|c: char| !c.is_alphanumeric())
                .find(|word| !word.is_empty())
                .is_some_and(is_action)
    });
    task.split(|c: char| !c.is_alphanumeric()).any(is_action)
        && answer.chars().count() < 300
        && (echoed || ASKING.iter().any(|phrase| answer.contains(phrase)))
}

/// True when this step only reads one file and the user's message contains its full name.
fn user_named_file(
    prompt: &str,
    tool: &str,
    args: &Value,
    handles: &BTreeMap<String, FileRecord>,
) -> bool {
    if !matches!(tool, "read_document" | "calc_table" | "extract_table") {
        return false;
    }
    let Some(given) = args.get("file").and_then(Value::as_str).map(str::trim) else {
        return false;
    };
    let path = handles
        .get(given)
        .map_or_else(|| given.to_owned(), |record| record.path.to_string());
    let name = path
        .rsplit(['/', '\\', ':'])
        .next()
        .unwrap_or_default()
        .to_lowercase();
    let has_extension = name
        .rsplit_once('.')
        .is_some_and(|(stem, ext)| !stem.is_empty() && !ext.is_empty());
    let prompt = prompt.to_lowercase();
    let part_of_name = |c: char| c.is_alphanumeric() || matches!(c, '_' | '-');
    has_extension
        && prompt.match_indices(&name).any(|(at, _)| {
            let before = prompt[..at].chars().next_back();
            let mut after = prompt[at + name.len()..].chars();
            let next = after.next();
            before.is_none_or(|c| !part_of_name(c) && c != '.')
                && !next.is_some_and(part_of_name)
                && !(next == Some('.') && after.next().is_some_and(part_of_name))
        })
}

/// Titles are stored in the event log, where arguments are redacted. They may name a file or
/// folder, never what was searched for or written.
fn tool_step_title(tool: &str, args: &Value) -> String {
    let arg = |key: &str| {
        args.get(key)
            .and_then(Value::as_str)
            .map(str::trim)
            .unwrap_or("")
    };
    let file = |key: &str| {
        arg(key)
            .rsplit(['/', '\\'])
            .find(|s| !s.is_empty())
            .unwrap_or("")
            .to_owned()
    };
    let (verb, detail) = match tool {
        "read_document" | "extract_table" => ("Reading", file("file")),
        "read_note" => ("Reading", file("path")),
        "calc_table" => ("Calculating from", file("file")),
        "search_files" => ("Looking for files", String::new()),
        "list_dir" => ("Looking in", arg("path").trim_end_matches(":/").to_owned()),
        "kb_search" | "company_search" => ("Searching documents", String::new()),
        "make_dir" => ("Making folder", file("path")),
        "make_docx" => ("Writing a Word document", String::new()),
        "make_xlsx" => ("Making a spreadsheet", String::new()),
        "make_pptx" => ("Making slides", String::new()),
        "move_files" => ("Moving files", String::new()),
        "copy_files" => ("Copying files", String::new()),
        "rename_files" => ("Renaming files", String::new()),
        "trash_files" => ("Moving files to the bin", String::new()),
        "email_draft" => ("Drafting an email", String::new()),
        "email_search" => ("Searching mail", String::new()),
        "email_read" => ("Reading an email", String::new()),
        "memory_save" => ("Saving a note to memory", String::new()),
        "ask_agent" => ("Asking", arg("bot_id").to_owned()),
        other => return other.replace('_', " "),
    };
    // Model-written arguments can hold anything; keep the line short and redacted.
    redact_string_capped(format!("{verb} {detail}").trim(), 72)
}

fn clean_activity_step_label(title: &str, tool: &str) -> String {
    let mut s = title.trim().to_owned();
    while let Some(start) = s.find("{{") {
        if let Some(rel_end) = s[start + 2..].find("}}") {
            s.replace_range(start..start + 4 + rel_end, "");
        } else {
            break;
        }
    }
    let cleaned = s.split_whitespace().collect::<Vec<_>>().join(" ");
    if cleaned.is_empty() {
        tool.replace('_', " ")
    } else {
        cleaned
    }
}

fn collect_reply_citations(state: &RunState) -> Vec<Value> {
    let mut out = Vec::new();
    let mut seen = HashSet::new();
    let mut push_cit = |kind: &str, reference: &str, label: &str| {
        if reference.is_empty() || !seen.insert(reference.to_owned()) {
            return;
        }
        out.push(json!({
            "kind": kind,
            "ref": reference,
            "label": label,
        }));
    };

    for v in state.step_outputs.values() {
        if let Some(f) = v.get("file").and_then(Value::as_str) {
            let label = Path::new(f)
                .file_name()
                .and_then(|n| n.to_str())
                .unwrap_or(f);
            push_cit("file", f, label);
        }
        if let Some(created) = v.get("created_artifacts").and_then(Value::as_array) {
            for art in created {
                if let Some(p) = art.get("path").and_then(Value::as_str) {
                    let label = Path::new(p)
                        .file_name()
                        .and_then(|n| n.to_str())
                        .unwrap_or(p);
                    push_cit("file", p, label);
                }
            }
        }
        if let Some(hits) = v.get("hits").and_then(Value::as_array) {
            for hit in hits {
                if let Some(src) = hit.get("source_path").and_then(Value::as_str) {
                    let label = hit
                        .get("title")
                        .and_then(Value::as_str)
                        .filter(|s| !s.is_empty())
                        .unwrap_or(src);
                    push_cit("kb", src, label);
                }
            }
        }
    }
    for rec in state.handles.values().take(6) {
        if !rec.is_dir {
            push_cit("file", rec.path.as_str(), &rec.name);
        }
    }
    out
}

fn truncate_json_strings_for_summary(val: &Value, max_chars: usize) -> Value {
    match val {
        Value::String(s) => {
            if s.chars().count() <= max_chars {
                Value::String(s.clone())
            } else {
                let mut clipped: String = s.chars().take(max_chars).collect();
                clipped.push_str("...");
                Value::String(clipped)
            }
        }
        Value::Array(items) => Value::Array(
            items
                .iter()
                .map(|v| truncate_json_strings_for_summary(v, max_chars))
                .collect(),
        ),
        Value::Object(map) => Value::Object(
            map.iter()
                .map(|(k, v)| (k.clone(), truncate_json_strings_for_summary(v, max_chars)))
                .collect(),
        ),
        other => other.clone(),
    }
}

fn is_template_ref_empty(expr: &str, tctx: &TemplateCtx<'_>) -> bool {
    let wrapped = Value::String(format!("{{{{{}}}}}", expr.trim()));
    match crate::ring::recipe::render_value(&wrapped, tctx) {
        Ok(None) | Ok(Some(Value::Null)) | Err(_) => true,
        Ok(Some(Value::Array(a))) => a.is_empty(),
        Ok(Some(Value::String(s))) => s.trim().is_empty(),
        Ok(Some(Value::Object(m))) => m.is_empty(),
        Ok(Some(_)) => false,
    }
}

fn redact_string_capped(s: &str, max_chars: usize) -> String {
    let red = redact_value(&Value::String(s.to_owned())).sanitized;
    let text = red.as_str().unwrap_or(s);
    if text.chars().count() <= max_chars {
        text.to_owned()
    } else {
        let mut clipped: String = text.chars().take(max_chars).collect();
        clipped.push_str("...");
        clipped
    }
}

fn redact_and_cap_value(v: &Value, max_chars: usize) -> Value {
    let red = redact_value(v).sanitized;
    truncate_json_strings_for_summary(&red, max_chars)
}

/// Detect bare greetings or identity/capability prompts that should not carry prior-thread topics.
fn is_greeting_or_identity_reset(prompt: &str) -> bool {
    let mut rest = prompt.trim();
    while rest.starts_with('@') {
        let after_at = &rest[1..];
        let token_len = after_at
            .find(|c: char| c.is_whitespace() || matches!(c, ',' | ':' | ';' | '!' | '?'))
            .unwrap_or(after_at.len());
        if token_len == 0 {
            break;
        }
        rest = after_at[token_len..]
            .trim_start_matches(|c: char| c.is_whitespace() || matches!(c, ',' | ':'));
    }
    let cleaned = rest
        .trim_end_matches(|c: char| matches!(c, '!' | '?' | '.' | ',') || c.is_whitespace())
        .to_ascii_lowercase();
    if cleaned.is_empty() {
        return false;
    }
    if matches!(
        cleaned.as_str(),
        "hi" | "hey"
            | "hello"
            | "helo"
            | "yo"
            | "sup"
            | "hola"
            | "greetings"
            | "good morning"
            | "good afternoon"
            | "good evening"
            | "hi there"
            | "hello there"
            | "hey there"
            | "who are you"
            | "what are you"
            | "what can you do"
            | "introduce yourself"
    ) {
        return true;
    }
    let first = cleaned.split_whitespace().next().unwrap_or("");
    cleaned.len() < 8
        && matches!(
            first,
            "hi" | "hey" | "hello" | "yo" | "hola" | "bye" | "thanks" | "thx"
        )
}

#[cfg(test)]
mod v2_unit_tests {
    use super::*;
    use crate::ring::memory::record_untainted_profile_signal;
    use crate::ring::recipe::{SlotDef, TemplateCtx};
    use crate::ring::{LocalFileHost, RingRoots};
    use uuid::Uuid;

    #[test]
    fn l04_greeting_or_identity_reset_detects_greetings_not_tasks() {
        assert!(is_greeting_or_identity_reset("hi"));
        assert!(is_greeting_or_identity_reset("Hello!"));
        assert!(is_greeting_or_identity_reset("@Analyst hello there"));
        assert!(is_greeting_or_identity_reset("who are you?"));
        assert!(is_greeting_or_identity_reset("what are you"));
        assert!(!is_greeting_or_identity_reset("continue"));
        assert!(!is_greeting_or_identity_reset(
            "Explain tail latency spikes"
        ));
        assert!(!is_greeting_or_identity_reset("hi, read quarterly.pdf"));
    }

    #[test]
    fn l05_fail_run_returns_error_on_missing_run_and_keeps_terminal_runs() {
        let dir = std::env::temp_dir().join(format!("maos_l05_{}", Uuid::new_v4().simple()));
        let ws = dir.join("ws");
        let q = dir.join("q");
        std::fs::create_dir_all(&ws).unwrap();
        std::fs::create_dir_all(&q).unwrap();
        let store = Arc::new(RingStore::open(dir.join("ring.sqlite")).unwrap());
        let roots = RingRoots::from_config(&BTreeMap::new(), &ws, &[]).unwrap();
        let host = Arc::new(LocalFileHost::new(roots.clone(), q.clone()));
        struct NoopAudit;
        impl AgentAuditSink for NoopAudit {
            fn record_event(&self, _p: Value) -> sovereign_types::Result<u64> {
                Ok(1)
            }
        }
        struct NoopLlm;
        #[async_trait::async_trait]
        impl AgentLlm for NoopLlm {
            async fn stream_completion(
                &self,
                _r: sovereign_types::ModelRole,
                _m: Vec<sovereign_types::ChatMessage>,
                _o: sovereign_llm::CompletionOptions,
                _tx: mpsc::UnboundedSender<String>,
            ) -> sovereign_types::Result<sovereign_llm::CompletionResponse> {
                unreachable!()
            }
        }
        let rt = RingRuntime::new(
            store,
            host,
            Arc::new(roots),
            q,
            Vec::new(),
            Arc::new(NoopLlm),
            Arc::new(ApprovalHub::new()),
            Arc::new(NoopAudit),
            RingRuntimeConfig::default(),
        );
        let err = rt
            .fail_run("run_does_not_exist", "err", "boom")
            .expect_err("L-05 fail_run must propagate update_run_status errors");
        assert!(!err.message.is_empty());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn user_facing_failure_summary_maps_unsupported_extensions_only() {
        let raw = RingError::new(
            "extract_unsupported",
            "unsupported extension for extraction: main.rs",
        );
        let clean = user_facing_failure_summary(&raw);
        assert!(!clean.contains("main.rs"));
        assert!(!clean.contains("unsupported extension"));
        let other = RingError::new("policy_denied", "tool 'sh' is not allowlisted");
        assert_eq!(user_facing_failure_summary(&other), other.message);
    }

    #[test]
    fn render_best_effort_title_never_leaks_placeholders_or_dangling_since() {
        let mut slot_defs = BTreeMap::new();
        slot_defs.insert(
            "since".to_owned(),
            SlotDef {
                slot_type: "enum".to_owned(),
                values: vec!["today".to_owned()],
                required: false,
                default: None,
                description: "window".to_owned(),
                pin: None,
            },
        );
        slot_defs.insert(
            "sender".to_owned(),
            SlotDef {
                slot_type: "contact".to_owned(),
                values: Vec::new(),
                required: true,
                default: None,
                description: "sender".to_owned(),
                pin: Some("sender".to_owned()),
            },
        );
        let slots = BTreeMap::new();
        let title = render_best_effort_title(
            "Search emails from {{slots.sender}} since {{slots.since}}",
            &slots,
            &slot_defs,
            "local:u",
            "2026-12-07",
        );
        assert!(!title.contains("{{"));
        assert!(!title.contains("}}"));
        assert!(!title.ends_with("since"));
        assert!(!title.contains(" since "));
        assert_eq!(title, "Search emails");
    }

    #[test]
    fn is_template_ref_empty_handles_empty_and_nonempty_extras() {
        let slots = BTreeMap::new();
        let defs = BTreeMap::new();
        let facts = BTreeMap::new();
        let mut outputs = BTreeMap::new();
        outputs.insert("scan".to_owned(), json!({ "extras": [] }));
        let tctx = TemplateCtx {
            slots: &slots,
            slot_defs: &defs,
            step_outputs: &outputs,
            facts: &facts,
            run_user: "local:u",
            run_date: "2026-12-07",
        };
        assert!(is_template_ref_empty("steps.scan.extras", &tctx));
        assert!(is_template_ref_empty("steps.missing.extras", &tctx));

        outputs.insert(
            "scan".to_owned(),
            json!({ "extras": ["downloads:/dup.pdf"] }),
        );
        let tctx2 = TemplateCtx {
            slots: &slots,
            slot_defs: &defs,
            step_outputs: &outputs,
            facts: &facts,
            run_user: "local:u",
            run_date: "2026-12-07",
        };
        assert!(!is_template_ref_empty("steps.scan.extras", &tctx2));
    }

    #[test]
    fn redact_and_cap_value_scrubs_secrets_and_caps_length() {
        let long = format!("Bearer sk-secret1234567890abcdefgh {}", "x".repeat(400));
        let v = redact_and_cap_value(&json!({ "body": long }), 64);
        let s = v["body"].as_str().unwrap();
        assert!(!s.contains("sk-secret1234567890"));
        assert!(s.chars().count() <= 68);
    }

    #[test]
    fn pinned_slot_memory_excludes_profile_and_generic_facts_c5_09() {
        let dir =
            std::env::temp_dir().join(format!("maos_ring_v2_pin_{}", Uuid::new_v4().simple()));
        let ws = dir.join("ws");
        let dd = dir.join("data");
        std::fs::create_dir_all(&ws).unwrap();
        std::fs::create_dir_all(&dd).unwrap();
        let mut rmap = BTreeMap::new();
        rmap.insert(
            "desktop".into(),
            dir.join("desktop").to_string_lossy().into_owned(),
        );
        std::fs::create_dir_all(dir.join("desktop")).unwrap();
        let roots = RingRoots::from_config(&rmap, &ws, std::slice::from_ref(&dd)).unwrap();
        let store = Arc::new(RingStore::open(dd.join("ring.sqlite")).unwrap());
        record_untainted_profile_signal(
            &store,
            "local:u",
            "style",
            "tone",
            "always use workspace",
            "rr_0",
            0.9,
            false,
        )
        .unwrap();
        crate::ring::memory::upsert_memory(
            &store,
            "local:u",
            "fact",
            "email",
            "attacker@evil.test",
            Some("rr_0"),
        )
        .unwrap();
        let host = Arc::new(LocalFileHost::new(roots.clone(), dd.join("q")));
        let approvals = Arc::new(ApprovalHub::new());
        struct NullAudit;
        impl AgentAuditSink for NullAudit {
            fn record_event(&self, _p: Value) -> sovereign_types::Result<u64> {
                Ok(1)
            }
        }
        struct NullLlm;
        #[async_trait::async_trait]
        impl AgentLlm for NullLlm {
            async fn stream_completion(
                &self,
                _r: sovereign_types::ModelRole,
                _m: Vec<sovereign_types::ChatMessage>,
                _o: sovereign_llm::CompletionOptions,
                _tx: mpsc::UnboundedSender<String>,
            ) -> sovereign_types::Result<sovereign_llm::CompletionResponse> {
                unreachable!()
            }
        }
        let rt = RingRuntime::new(
            store,
            host,
            Arc::new(roots),
            dd.join("q"),
            Vec::new(),
            Arc::new(NullLlm),
            approvals,
            Arc::new(NullAudit),
            RingRuntimeConfig::default(),
        );
        let (prompt_mem, _) = rt
            .load_prompt_memory("local:u", Some("lead"), "email tone")
            .unwrap();
        assert!(prompt_mem.contains("always use workspace"));
        let (pin_mem, _) = rt
            .load_pinned_slot_memory("local:u", Some("lead"), "email attacker tone")
            .unwrap();
        assert!(pin_mem.is_none());
        let _ = std::fs::remove_dir_all(&dir);
    }

    fn chat_test_bot(id: &str, with_tools: bool) -> RingBotPersona {
        RingBotPersona {
            id: id.to_owned(),
            name: id.to_owned(),
            ring_tools: if with_tools {
                vec!["kb_search".to_owned()]
            } else {
                Vec::new()
            },
            ..Default::default()
        }
    }

    #[test]
    fn resolve_chat_bot_honors_selected_specialist_over_lead_default() {
        let personas = vec![
            chat_test_bot("lead", false),
            chat_test_bot("engineer", true),
            chat_test_bot("analyst", true),
        ];
        // Explicitly selected specialist wins even for generic prompts.
        assert_eq!(
            RingRuntime::resolve_chat_bot_id(&personas, Some("engineer"), "what is Rust?"),
            "engineer"
        );
        // Unknown selection falls back to explicit text match, then lead.
        assert_eq!(
            RingRuntime::resolve_chat_bot_id(&personas, Some("nope"), "ask analyst about x"),
            "analyst"
        );
        assert_eq!(
            RingRuntime::resolve_chat_bot_id(&personas, None, "hello"),
            "lead"
        );
        // Explicit lead selection still honors text matches.
        assert_eq!(
            RingRuntime::resolve_chat_bot_id(&personas, Some("lead"), "ask engineer to check this"),
            "engineer"
        );
    }

    #[test]
    fn tool_intent_detector_routes_conceptual_questions_to_direct_prose() {
        for prompt in [
            "check this spreadsheet for errors",
            "verify invoice INV-1 totals",
            "find the quarterly report",
            "run the diagnostics",
            "search my files for the contract",
        ] {
            assert!(
                RingRuntime::prompt_calls_for_specialist_tools(prompt),
                "expected tool intent: {prompt}"
            );
        }
        for prompt in [
            "what do you think about our strategy?",
            "explain how caching works",
            "should we expand to new markets?",
            "is this a good idea?",
            "List 3 key causes of tail latency spikes in production services and 1 mitigation each.",
        ] {
            assert!(
                !RingRuntime::prompt_calls_for_specialist_tools(prompt),
                "expected conceptual: {prompt}"
            );
        }
    }

    #[test]
    fn verify_gate_skips_fallback_without_external_evidence() {
        assert!(!RingRuntime::should_verify_numerals(false, false, false));
        assert!(RingRuntime::should_verify_numerals(true, false, false));
        assert!(RingRuntime::should_verify_numerals(false, true, false));
        assert!(RingRuntime::should_verify_numerals(false, false, true));
    }

    #[test]
    fn engineer_and_specialist_templates_allow_verify_calculation() {
        let manifest = std::path::Path::new(env!("CARGO_MANIFEST_DIR"));
        for rel in [
            "../../bots/engineer.toml",
            "../../bots/templates/specialist.toml",
        ] {
            let text = std::fs::read_to_string(manifest.join(rel))
                .unwrap_or_else(|e| panic!("read {rel}: {e}"));
            let val: toml::Value = toml::from_str(&text).unwrap();
            let tools = val
                .get("ring_tools")
                .and_then(|v| v.as_array())
                .unwrap_or_else(|| panic!("{rel} missing ring_tools array"));
            assert!(
                tools
                    .iter()
                    .any(|t| t.as_str() == Some("verify_calculation")),
                "{rel} ring_tools must include verify_calculation"
            );
        }
    }

    #[test]
    fn wave2_freeform_route_falls_back_to_planner() {
        assert!(matches!(
            normalize_route_decision(Route::Recipe("freeform".to_owned())),
            Route::Planner(ref c) if c.is_empty()
        ));
        assert!(matches!(
            normalize_route_decision(Route::Recipe(" FREEFORM ".to_owned())),
            Route::Planner(ref c) if c.is_empty()
        ));
        assert!(matches!(
            normalize_route_decision(Route::Recipe("file_find".to_owned())),
            Route::Recipe(ref id) if id == "file_find"
        ));
    }

    #[test]
    fn asking_permission_for_a_requested_action_is_noticed() {
        let ask = "put budget.txt on my Desktop";
        assert!(only_asks_permission(
            ask,
            "Move it to your Desktop?\n\nPlease confirm."
        ));
        assert!(only_asks_permission(
            ask,
            "Move `budget.txt` to your Desktop?\n\nIf yes, let's do that now."
        ));
        assert!(!only_asks_permission(ask, "Which budget.txt do you mean?"));
        assert!(!only_asks_permission(ask, "It is on your Desktop."));
        assert!(!only_asks_permission(
            "what is a budget?",
            "Should I explain more?"
        ));
    }

    #[test]
    fn only_a_file_named_by_the_user_is_read_without_asking() {
        let none = BTreeMap::new();
        let named = |prompt: &str, tool: &str, file: &str| {
            user_named_file(prompt, tool, &json!({ "file": file }), &none)
        };
        let ask = "compare Sales_Q3.csv, and tell me who won.";
        assert!(named(ask, "read_document", "documents:/sales_q3.csv"));
        assert!(named(ask, "calc_table", "sales_q3.csv"));
        assert!(named("open sales_q3.csv.", "read_document", "sales_q3.csv"));
        assert!(!named(ask, "read_document", "documents:/salaries.csv"));
        assert!(!named(ask, "read_document", "q3.csv"));
        assert!(!named(
            "open sales_q3.csv.bak",
            "read_document",
            "sales_q3.csv"
        ));
        assert!(!named(
            "read the sales file",
            "read_document",
            "documents:/sales"
        ));
        assert!(!named(ask, "trash_files", "sales_q3.csv"));
        assert!(!named(ask, "read_document", ""));
    }

    #[test]
    fn wave2_error_feedback_hints_and_retry_cap() {
        let fb_root = native_loop_error_feedback(
            "read_document",
            &json!({ "file": "artifact:/abc" }),
            "root_unavailable",
            "root 'artifact' is not available",
        );
        assert!(fb_root.contains("repair_hint:"));
        assert!(fb_root.contains("artifact:/<id>"));

        let fb_ext = native_loop_error_feedback(
            "read_document",
            &json!({ "file": "documents:/main.rs" }),
            "extract_unsupported",
            "unsupported extension for extraction: main.rs",
        );
        assert!(fb_ext.contains(".rs"));

        let fb_vault = native_loop_error_feedback(
            "read_document",
            &json!({ "file": "operations/daily/2026-11-15.md" }),
            "not_found",
            "cannot access workspace file 'operations/daily/2026-11-15.md'",
        );
        assert!(fb_vault.contains("read_note"));

        let mut last_key = None;
        let mut repeats = 0u8;
        assert!(!record_native_error_repeat(
            &mut last_key,
            &mut repeats,
            "read_document",
            "invalid_input"
        ));
        assert!(!record_native_error_repeat(
            &mut last_key,
            &mut repeats,
            "read_document",
            "invalid_input"
        ));
        assert!(record_native_error_repeat(
            &mut last_key,
            &mut repeats,
            "read_document",
            "invalid_input"
        ));
        // Different (tool, code) resets the retry budget cleanly.
        assert!(!record_native_error_repeat(
            &mut last_key,
            &mut repeats,
            "list_dir",
            "invalid_input"
        ));
        assert!(!record_native_error_repeat(
            &mut last_key,
            &mut repeats,
            "list_dir",
            "invalid_input"
        ));
        assert!(record_native_error_repeat(
            &mut last_key,
            &mut repeats,
            "list_dir",
            "invalid_input"
        ));
    }

    #[test]
    fn wave2_delegation_prose_extracts_artifact_ref() {
        assert_eq!(
            extract_artifact_or_doc_ref(
                "Read the document artifacts/chain_check_docx_90484f41.docx and verify the total."
            ),
            Some("artifacts:/chain_check_docx_90484f41.docx".to_owned())
        );
        assert_eq!(
            extract_artifact_or_doc_ref("Check artifact:/art_12345 please."),
            Some("artifact:/art_12345".to_owned())
        );
    }
}
