pub mod executor;
pub mod filehost;
pub mod fsops;
pub mod llmcalls;
pub mod mail;
pub mod memory;
pub mod policy;
pub mod recipe;
pub mod roots;
pub mod router;
pub mod store;
pub mod tools;
pub mod types;
pub mod verify;

pub use executor::{RingRuntime, RingRuntimeConfig, StartRun};
pub use filehost::{sha256_file, FileHost, LocalFileHost};
pub use fsops::{
    apply_batch, plan_batch, purge_expired, reconcile_after_crash, undo_journal,
    validate_entry_name, Batch, BatchApplyMeta, BatchApplyResult, BatchOpKind, BatchRequest,
    MovedEntry, OpFailure, PlannedOp, UndoResult,
};
pub use llmcalls::{call_prose, fill_args, fill_slots};
pub use mail::{
    build_email_preview, extract_bare_email_from_header, normalize_thread_key,
    parse_strict_email_address, strip_html_to_text, validate_header_text,
    verify_and_read_attachment_bytes, wrap_email_context_value, wrap_evidence,
    DraftAttachmentCheck, DraftCheckInput, MailAttachmentInfo, MailFuture, MailMessage, MailPolicy,
    MailPolicyConfig, MailPolicyReport, MailReader, MailSearchItem, MailSearchQuery, MailTransport,
    OutgoingMail, ALLOWED_ATTACHMENT_EXTENSIONS, EVIDENCE_PREFIX, EVIDENCE_SUFFIX,
};
pub use memory::{
    create_contact, delete_contact, delete_memory, list_contacts, list_memory, lookup_contacts,
    resolve_contact_words, upsert_memory, validate_contact_email, ContactMatch, ContactResolution,
};
pub use policy::{check_pins, tier_for, tier_for_recipe_step, vpath_matches_pin};
pub use recipe::{
    load_recipes_dir, parse_recipe_str, render_args_map, render_string, render_value, Recipe,
    RecipeFinish, RecipeMatch, RecipeStepDef, SlotDef, TemplateCtx,
};
pub use roots::RingRoots;
pub use router::{route, Route};
pub use store::RingStore;
pub use tools::{
    apply, find_tool, format_tool_output_for_model, preview, PreparedAction, PreviewOutcome,
    RingToolSpec, SchemaCtx, ToolRunCtx, RING_FS_TOOLS,
};
pub use types::{
    generate_prefixed_id, is_valid_root_name, now_utc_rfc3339, sanitize_display_name, AppliedOp,
    ApprovalId, AutoApprove, ConflictPolicy, ContactRecord, ContactRow, DecisionExtras,
    DelegationId, DoneStatus, DraftId, DraftRow, DraftStatus, Effect, EmailAttachmentMeta,
    EmailEdits, FileMeta, FileOp, FileOpPreviewItem, FileOpsCounts, FileOpsPreview, FileRecord,
    FileRef, FileTypeFilter, JournalId, JournalKind, JournalOpRow, JournalRow, JournalStatus,
    MailSummaryRecord, MemoryItem, OpKind, OpOutcome, OpStatus, Plan, PlanId, PlanPins, PlanSource,
    PlanStep, PreviewConflict, RingError, RingEvent, RingResult, RootInfo, RunId, RunMode, RunRow,
    RunState, RunStatus, SearchOutcome, SearchQuery, SearchSort, StepStatus, Taint, TaintLevel,
    TaintSource, Tier, UndoPreview, VPath,
};
pub use verify::{
    build_run_evidence, check_numerals, substitute_facts, UnsupportedClaim, VerifierReport,
};
