pub mod delegate;
pub mod executor;
pub mod extract;
pub mod filehost;
pub mod fsops;
pub mod llmcalls;
pub mod mail;
pub mod memory;
pub mod persona;
pub mod policy;
pub mod recipe;
pub mod roots;
pub mod router;
pub mod routines;
pub mod store;
pub mod tools;
pub mod types;
pub mod verify;

pub use delegate::{
    child_tool_catalogue, eligible_delegation_bots, estimate_completion_tokens,
    estimate_messages_tokens, extract_facts_from_child_tool_result, match_explicit_delegation,
    parse_at_mentions, wrap_untrusted_context_value, ChildBudget, CHILD_MAX_STEPS,
    CHILD_WALL_CLOCK_SECS, DEFAULT_DELEGATION_MAX_TOKENS, DEFAULT_MAX_DELEGATION_DEPTH,
    MAX_COWORKER_REPLIES, MAX_DELEGATIONS_PER_RUN, MIN_CHILD_CALL_BUDGET, REPORT_BUDGET_RESERVE,
};
pub use executor::{CallerResolver, RingExecutorMode, RingRuntime, RingRuntimeConfig, StartRun};
pub use extract::{
    extract_plain_text_bytes, file_ext_lower, is_plain_text_ext, parse_csv_tables, DocExtractor,
    ExtractFuture, ExtractedText, PlainTextExtractor, PLAIN_TEXT_EXTENSIONS,
};
pub use filehost::{sha256_file, FileHost, LocalFileHost};
pub use fsops::{
    apply_batch, apply_batch_with_artifacts, plan_batch, plan_batch_with_artifacts, purge_expired,
    reconcile_after_crash, undo_journal, validate_entry_name, Batch, BatchApplyMeta,
    BatchApplyResult, BatchOpKind, BatchRequest, MovedEntry, OpFailure, PlannedOp, UndoResult,
    MAX_ARCHIVE_INPUT_BYTES,
};
pub use llmcalls::{
    call_child_report, call_child_report_with_budget, call_extract_fields, call_prose,
    call_prose_with_feedback, call_prose_with_layout, fill_args, fill_args_with_budget,
    fill_args_with_tokens, fill_slots, plan_child, plan_child_with_budget, ChildPlanEntry,
    ExtractFieldClaimSpec, ExtractedFieldClaim, ProsePromptLayout,
};
pub use mail::{
    build_email_preview, extract_bare_email_from_header, is_wrapped_evidence,
    neutralize_evidence_markers, normalize_thread_key, parse_strict_email_address,
    sanitize_header_text, sanitize_or_validate_inbound_headers, strip_html_to_text,
    validate_header_text, verify_and_read_attachment_bytes, wrap_email_context_value,
    wrap_evidence, DraftAttachmentCheck, DraftCheckInput, MailAttachmentInfo, MailCaller,
    MailFuture, MailMessage, MailPolicy, MailPolicyConfig, MailPolicyReport, MailReader,
    MailSearchItem, MailSearchQuery, MailTransport, OutgoingMail, ALLOWED_ATTACHMENT_EXTENSIONS,
    EVIDENCE_PREFIX, EVIDENCE_SUFFIX,
};
pub use memory::{
    create_contact, delete_contact, delete_memory, list_contacts, list_memory, lookup_contacts,
    resolve_contact_words, upsert_memory, upsert_memory_with_taint, validate_contact_email,
    ContactMatch, ContactResolution,
};
pub use persona::{
    build_cache_stable_system_prompt, default_avatar_color_for_bot, fill_role_template,
    normalize_avatar_color, normalize_avatar_glyph, RoleTemplateGlossary, AVATAR_GLYPHS,
    D4_AVATAR_PALETTE,
};
pub use policy::{check_pins, tier_for, tier_for_recipe_step, vpath_matches_pin};
pub use recipe::{
    load_recipes_dir, parse_recipe_str, render_args_map, render_string, render_value, Recipe,
    RecipeFinish, RecipeMatch, RecipeStepDef, SlotDef, TemplateCtx,
};
pub use roots::RingRoots;
pub use router::{
    all_coworker_tool_names, has_external_destination, merge_vpath_slot_pin,
    pin_explicit_slot_values, route, Route,
};
pub use store::{
    LocalMailboxBackend, MailAccountRow, MailMessageRow, MailPeerRow, RelayQueueRow, RingStore,
    MAIL_MAX_BYTES_PER_USER, MAIL_MAX_MESSAGES_PER_USER,
};
pub use tools::{
    apply, apply_with_artifacts, find_tool, format_tool_output_for_model, preview,
    preview_with_extra, preview_with_extract, preview_with_mail, validate_folder_vpath, DocToolCtx,
    ExtractRunCtx, MailToolCtx, PreparedAction, PreviewOutcome, RingToolSpec, RunControlKind,
    SchemaCtx, ToolRunCtx, RING_DOC_AND_AGENT_TOOLS, RING_FS_TOOLS, RING_MAIL_TOOLS,
};
pub use types::{
    format_compact_number, generate_prefixed_id, is_valid_root_name, now_utc_rfc3339,
    sanitize_display_name, AgentFinding, AgentReport, AgentReportError, AppliedOp, ApprovalId,
    AutoApprove, CaptureCandidate, CaptureTriggerContext, ConflictPolicy, ContactRecord,
    ContactRow, CoworkerMemoryGroups, CreateMemoryV2Input, CreateRoutineInput, DecisionExtras,
    DelegationId, DocTable, DoneStatus, DraftId, DraftRow, DraftStatus, Effect,
    EmailAttachmentMeta, EmailEdits, FileMeta, FileOp, FileOpPreviewItem, FileOpsCounts,
    FileOpsPreview, FileRecord, FileRef, FileTypeFilter, GroupedMemoryResponse,
    InsertTelemetryInput, JournalId, JournalKind, JournalOpRow, JournalRow, JournalStatus,
    MailSummaryRecord, MemoryItem, MemoryJournalEntry, MemoryStats, MemoryTidyReport,
    MemoryV2WriteResult, OpKind, OpOutcome, OpStatus, PatchRoutineInput, Plan, PlanId, PlanPins,
    PlanSlotInfo, PlanSource, PlanStep, PreviewConflict, ProfileEntry, RingBotPersona, RingCardRow,
    RingError, RingEvent, RingInboxRow, RingResult, RingThreadDetail, RingThreadSummary, RootInfo,
    RoutineMissedPolicy, RoutineOverlapPolicy, RoutineRow, RoutineRunLocation, RoutineRunRow,
    RunId, RunMode, RunRow, RunState, RunStatus, SearchOutcome, SearchQuery, SearchSort,
    StepStatus, StoredCell, StoredTable, TableCellValue, Taint, TaintLevel, TaintSource,
    TelemetryEntry, ThreadCheckpoint, ThreadDocRow, Tier, UndoPreview, UpsertThreadDocInput, VPath,
    ABOUT_ME_CAP_CHARS, CAPTURE_IDLE_MIN_TURNS, CAPTURE_IDLE_SECS, CAPTURE_MAX_OPS,
    CAPTURE_TURN_INTERVAL, CHECKPOINT_HEADING_CAP_CHARS, CHECKPOINT_TOTAL_CAP_CHARS,
    DEFAULT_MEMORY_CAP_CHARS, MAX_ROUTINE_CATCH_UP, ROUTINE_CARD_TTL_HOURS,
};
pub use verify::{
    build_run_evidence, check_numerals, replace_unsupported_sentences, substitute_facts,
    UnsupportedClaim, VerifierReport, UNVERIFIED_PROSE_FALLBACK,
};
