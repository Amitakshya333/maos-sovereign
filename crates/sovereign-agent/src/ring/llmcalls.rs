use crate::loop_runner::AgentLlm;
use crate::ring::delegate::{
    estimate_completion_tokens, estimate_messages_tokens, ChildBudget, CHILD_MAX_STEPS,
};
use crate::ring::persona::{
    build_cache_stable_system_prompt, RoleTemplateGlossary, RING_SHARED_SYSTEM_PREFIX,
};
use crate::ring::recipe::{Recipe, RecipeStepDef, SlotDef};
use crate::ring::tools::{extract_artifact_or_doc_ref, find_tool, validate_folder_vpath, SchemaCtx};
use crate::ring::types::{
    AgentFinding, AgentReport, FileRef, RingBotPersona, RingError, RingResult, VPath,
};
use regex::Regex;
use serde_json::{json, Map, Value};
use sovereign_llm::{CompletionOptions, JsonSchemaResponseFormat, TokenUsage};
use sovereign_types::{ChatMessage, ChatRole, ModelRole};
use std::collections::BTreeMap;
use tokio::sync::mpsc;

const PLAN_MAX_TOKENS: u32 = 400;
const SLOTS_MAX_TOKENS: u32 = 300;
const ARGS_MAX_TOKENS: u32 = 700;
const ARGS_LONG_MAX_TOKENS: u32 = 1200;
const REPORT_MAX_TOKENS: u32 = 900;
const PROSE_MAX_TOKENS: u32 = 1500;
const RETRY_MAX_TOKENS_CAP: u32 = 2048;
const MAX_HANDLES_PER_CALL: usize = 120;

const SYSTEM_PLAN: &str = "Break the task into at most 6 steps using only tools in the `use` enum. Use `cannot_do` for any part none of the entries can perform and explain why in `intent`. Return JSON matching the schema.";
const SYSTEM_PLAN_CHILD: &str = "Break the task into at most 4 steps using only tools in the `use` enum. Use `cannot_do` for any part none of the entries can perform and explain why in `intent`. Return JSON matching the schema.";
const SYSTEM_SLOTS_PINNED: &str = "Extract only the requested pinned slot values directly from the user's prompt. Use null when the user did not specify a value. Return JSON matching the schema.";
const SYSTEM_SLOTS_OTHER: &str = "Extract the remaining recipe slot values from the user's prompt and run context. Use null when unspecified. Return JSON matching the schema.";
const SYSTEM_ARGS: &str = "Fill the missing tool arguments using only the provided file handles and context. Return JSON matching the schema.";
const SYSTEM_ARGS_WITH_PATHS: &str = "Fill the missing tool arguments using only the provided file handles, real virtual root prefixes listed below (for example downloads:/notes.txt), and context. Never write placeholder text or angle brackets. Return JSON matching the schema.";
const SYSTEM_REPORT: &str = "Summarize what you found for the coordinator using only grounded tool outputs, and cite exact source paths or handles in `findings`. If no tools were needed because the task is a harmless writing, drafting, brainstorming, or general question (for example writing an email or story), write the complete requested answer directly in `summary` instead of saying no tools were used. Never invent file names, numbers, or tool actions that did not occur. Return JSON matching the schema.";
const SYSTEM_PROSE: &str = "Answer directly and thoroughly in your specialist role using only the conversation, facts, and tool results provided. When no tool or fact outputs are present (general advisory or direct Q&A), give a complete, clear answer and stay honest about unavailable live data. When tool or fact outputs ARE present, ground every figure strictly in them. Never invent file names, numbers, or actions that did not occur. Never output internal flags or phrases such as 'requires_review' or 'It requires review'.";
const SYSTEM_EXTRACT: &str = "Extract each requested field verbatim from the document text. For each field return JSON {\"value\": ..., \"quote\": ...} where 'quote' is an exact verbatim substring copied from the text with exact punctuation (or null if absent) and 'value' is ONLY the plain scalar datum from that quote (e.g. {\"value\": 495.5, \"quote\": \"Amount: 495.50\"} or {\"value\": \"Acme Corp\", \"quote\": \"Vendor: Acme Corp\"}). Return both null if absent. Never invent, compute, or write expressions.";

struct ConstrainedSpec<'a> {
    schema_name: &'a str,
    system_prompt: &'a str,
    user_prompt: &'a str,
    schema: Value,
    initial_max_tokens: u32,
    budget: Option<(&'a ChildBudget, u32)>,
}

async fn call_constrained_json<T, F>(
    llm: &dyn AgentLlm,
    spec: ConstrainedSpec<'_>,
    model_calls: &mut usize,
    model_used: &mut String,
    validate: F,
) -> RingResult<T>
where
    F: Fn(&Value) -> RingResult<T>,
{
    let (val, _) =
        call_constrained_json_with_tokens(llm, spec, model_calls, model_used, validate).await?;
    Ok(val)
}

async fn call_constrained_json_with_tokens<T, F>(
    llm: &dyn AgentLlm,
    spec: ConstrainedSpec<'_>,
    model_calls: &mut usize,
    model_used: &mut String,
    validate: F,
) -> RingResult<(T, u32)>
where
    F: Fn(&Value) -> RingResult<T>,
{
    let sys_prompt = if spec.system_prompt.starts_with(RING_SHARED_SYSTEM_PREFIX) {
        spec.system_prompt.to_owned()
    } else {
        format!("{RING_SHARED_SYSTEM_PREFIX}{}", spec.system_prompt)
    };
    let mut messages = vec![
        ChatMessage::new(ChatRole::System, sys_prompt),
        ChatMessage::new(ChatRole::User, spec.user_prompt),
    ];
    let mut max_tokens = spec.initial_max_tokens;
    let mut last_err = String::new();
    let mut tokens_spent = 0u32;

    for attempt in 0..2 {
        let prompt_tokens = estimate_messages_tokens(&messages);
        let call_max_tokens = if let Some((child_budget, reserve)) = spec.budget {
            match child_budget.reserve_for_call(prompt_tokens, max_tokens, reserve) {
                Some(clamped) => clamped,
                None => {
                    return Err(RingError::new(
                        "delegation_budget",
                        format!(
                            "sub-agent token budget exhausted ({}/{})",
                            child_budget.spent(),
                            child_budget.limit
                        ),
                    ));
                }
            }
        } else {
            max_tokens
        };
        let opts = CompletionOptions {
            max_tokens: Some(call_max_tokens),
            temperature: Some(0.0),
            tools: Vec::new(),
            json_schema: Some(JsonSchemaResponseFormat {
                name: spec.schema_name.to_owned(),
                strict: true,
                schema: spec.schema.clone(),
            }),
            timeout_ms: None,
            enable_thinking: Some(false),
            ..CompletionOptions::default()
        };
        let (tx, _rx) = mpsc::unbounded_channel();
        let resp = llm
            .stream_completion(ModelRole::Reasoning, messages.clone(), opts, tx)
            .await
            .map_err(RingError::from)?;
        *model_calls += 1;
        let call_tokens = if let Some((child_budget, _)) = spec.budget {
            child_budget.charge_with_usage(prompt_tokens, &resp.content, resp.usage)
        } else {
            resp.usage
                .map(|u| u.completion_tokens)
                .filter(|&n| n > 0)
                .unwrap_or_else(|| estimate_completion_tokens(&resp.content))
        };
        tokens_spent = tokens_spent.saturating_add(call_tokens);
        if !resp.model.is_empty() {
            *model_used = resp.model.clone();
        }

        match serde_json::from_str::<Value>(resp.content.trim()) {
            Ok(val) => match validate(&val) {
                Ok(parsed) => return Ok((parsed, tokens_spent)),
                Err(e) => last_err = e.message,
            },
            Err(e) => last_err = format!("invalid JSON: {e}"),
        }

        if attempt == 0 {
            messages.push(ChatMessage::new(ChatRole::Assistant, resp.content));
            messages.push(ChatMessage::new(
                ChatRole::User,
                format!("Validation error: {last_err}. Return valid JSON matching the schema."),
            ));
            max_tokens = (max_tokens * 2).min(RETRY_MAX_TOKENS_CAP);
        }
    }

    Err(RingError::new("model_output_invalid", last_err))
}

#[derive(Debug, Clone, Default)]
pub struct ExtraFillHandles {
    pub artifacts: Vec<String>,
    pub tables: Vec<String>,
    pub user_attachments: Vec<String>,
    pub require_only_schema_required: bool,
}

/// Fix2/P2: planner/filler echo guard. A `task`/`intent` that merely repeats
/// the tool name (case-insensitive, e.g. `task: "ask_agent"`) carries no
/// delegable content and must be rejected so the caller can replan with the
/// real goal instead of spawning a nonsense child run.
pub fn task_is_tool_echo(task: &str, tool: &str) -> bool {
    let trimmed = task.trim();
    if trimmed.is_empty() {
        return true;
    }
    trimmed.eq_ignore_ascii_case(tool.trim())
}

fn append_memory_to_user(user_msg: &mut String, memory_section: Option<&str>) {
    if let Some(mem) = memory_section.map(str::trim).filter(|s| !s.is_empty()) {
        user_msg.push_str("\n\nMemory:\n");
        user_msg.push_str(mem);
    }
}

#[allow(clippy::too_many_arguments)]
pub async fn fill_slots(
    llm: &dyn AgentLlm,
    recipe: &Recipe,
    prompt: &str,
    available_roots: &[String],
    pinned_only: bool,
    state_summary: Option<&str>,
    memory_section: Option<&str>,
    model_calls: &mut usize,
    model_used: &mut String,
) -> RingResult<BTreeMap<String, Value>> {
    let target_slots: Vec<(&String, &SlotDef)> = recipe
        .slots
        .iter()
        .filter(|(_, def)| def.pin.is_some() == pinned_only)
        .collect();

    if target_slots.is_empty() {
        return Ok(BTreeMap::new());
    }

    let mut properties = Map::new();
    let mut required = Vec::new();
    let mut slot_descriptions = String::new();

    for (name, def) in &target_slots {
        required.push(Value::String((*name).clone()));
        properties.insert((*name).clone(), schema_for_slot(def, available_roots));
        slot_descriptions.push_str(&format!(
            "- {name} ({}): {}\n",
            def.slot_type, def.description
        ));
    }

    let schema = json!({
        "type": "object",
        "required": required,
        "additionalProperties": false,
        "properties": properties,
    });

    let mut user_msg = format!(
        "Recipe: {} ({})\nSlots:\n{}",
        recipe.id, recipe.description, slot_descriptions
    );
    append_memory_to_user(&mut user_msg, memory_section);
    user_msg.push_str("\nUser prompt: ");
    user_msg.push_str(prompt);
    if let Some(summary) = state_summary {
        if !summary.is_empty() {
            let label = if pinned_only {
                "\nStep label:\n"
            } else {
                "\nRun state:\n"
            };
            user_msg.push_str(label);
            user_msg.push_str(summary);
        }
    }

    let base_system = if pinned_only {
        SYSTEM_SLOTS_PINNED
    } else {
        SYSTEM_SLOTS_OTHER
    };

    call_constrained_json(
        llm,
        ConstrainedSpec {
            schema_name: if pinned_only { "pinned_slots" } else { "slots" },
            system_prompt: base_system,
            user_prompt: &user_msg,
            schema,
            initial_max_tokens: SLOTS_MAX_TOKENS,
            budget: None,
        },
        model_calls,
        model_used,
        |val| validate_slot_response(val, &target_slots, available_roots),
    )
    .await
}

fn schema_for_slot(def: &SlotDef, available_roots: &[String]) -> Value {
    match def.slot_type.as_str() {
        "vpath_dir" | "vpath_file" => {
            let roots_enum: Vec<Value> =
                available_roots.iter().cloned().map(Value::String).collect();
            json!({
                "anyOf": [
                    {
                        "type": "object",
                        "required": ["root", "rel"],
                        "additionalProperties": false,
                        "properties": {
                            "root": { "enum": roots_enum },
                            "rel": { "type": "string", "maxLength": 200 }
                        }
                    },
                    { "type": "null" }
                ]
            })
        }
        "enum" => {
            let mut vals: Vec<Value> = def.values.iter().cloned().map(Value::String).collect();
            vals.push(Value::Null);
            json!({ "enum": vals })
        }
        "date" => json!({
            "type": ["string", "null"],
            "pattern": "^(-\\d{1,3}d|\\d{4}-\\d{2}-\\d{2})$"
        }),
        "int" => json!({ "type": ["integer", "null"] }),
        "bool" => json!({ "type": ["boolean", "null"] }),
        "string_list" => json!({
            "type": ["array", "null"],
            "items": { "type": "string", "maxLength": 200 }
        }),
        "contact" => json!({ "type": ["string", "null"], "maxLength": 120 }),
        "contact_list" => json!({
            "type": ["array", "null"],
            "items": { "type": "string", "maxLength": 120 }
        }),
        _ => json!({ "type": ["string", "null"], "maxLength": 200 }),
    }
}

fn validate_slot_response(
    val: &Value,
    target_slots: &[(&String, &SlotDef)],
    available_roots: &[String],
) -> RingResult<BTreeMap<String, Value>> {
    let obj = val
        .as_object()
        .ok_or_else(|| RingError::invalid_input("slots output must be an object"))?;

    for k in obj.keys() {
        if !target_slots.iter().any(|(name, _)| *name == k) {
            return Err(RingError::invalid_input(format!("unexpected slot '{k}'")));
        }
    }

    let date_re = Regex::new(r"^(-\d{1,3}d|\d{4}-\d{2}-\d{2})$").expect("valid date regex");
    let mut out = BTreeMap::new();

    for (name, def) in target_slots {
        let raw_val = obj.get(*name).unwrap_or(&Value::Null);
        if raw_val.is_null() {
            out.insert((*name).clone(), Value::Null);
            continue;
        }
        let converted = match def.slot_type.as_str() {
            "vpath_dir" | "vpath_file" => {
                if let Some(m) = raw_val.as_object() {
                    let root = m.get("root").and_then(|v| v.as_str()).ok_or_else(|| {
                        RingError::invalid_input(format!("slot '{name}.root' must be string"))
                    })?;
                    let rel = m.get("rel").and_then(|v| v.as_str()).ok_or_else(|| {
                        RingError::invalid_input(format!("slot '{name}.rel' must be string"))
                    })?;
                    if !available_roots.iter().any(|r| r == root) {
                        return Err(RingError::invalid_input(format!(
                            "slot '{name}' root '{root}' is unavailable"
                        )));
                    }
                    let vp = VPath::from_parts(root, rel)?;
                    Value::String(vp.as_str().to_owned())
                } else {
                    return Err(RingError::invalid_input(format!(
                        "slot '{name}' must be {{root, rel}} or null"
                    )));
                }
            }
            "enum" => {
                let s = raw_val.as_str().ok_or_else(|| {
                    RingError::invalid_input(format!("slot '{name}' must be string or null"))
                })?;
                if !def.values.iter().any(|v| v == s) {
                    return Err(RingError::invalid_input(format!(
                        "slot '{name}' value '{s}' not in enum"
                    )));
                }
                Value::String(s.to_owned())
            }
            "date" => {
                let s = raw_val.as_str().ok_or_else(|| {
                    RingError::invalid_input(format!("slot '{name}' must be date string or null"))
                })?;
                if !date_re.is_match(s) {
                    return Err(RingError::invalid_input(format!(
                        "slot '{name}' date '{s}' must match YYYY-MM-DD or -<n>d"
                    )));
                }
                Value::String(s.to_owned())
            }
            "int" => {
                if !raw_val.is_i64() {
                    return Err(RingError::invalid_input(format!(
                        "slot '{name}' must be integer or null"
                    )));
                }
                raw_val.clone()
            }
            "bool" => {
                if !raw_val.is_boolean() {
                    return Err(RingError::invalid_input(format!(
                        "slot '{name}' must be boolean or null"
                    )));
                }
                raw_val.clone()
            }
            "string_list" | "contact_list" => {
                let arr = raw_val.as_array().ok_or_else(|| {
                    RingError::invalid_input(format!("slot '{name}' must be array or null"))
                })?;
                if !arr.iter().all(|v| v.is_string()) {
                    return Err(RingError::invalid_input(format!(
                        "slot '{name}' items must be strings"
                    )));
                }
                raw_val.clone()
            }
            _ => {
                let s = raw_val.as_str().ok_or_else(|| {
                    RingError::invalid_input(format!("slot '{name}' must be string or null"))
                })?;
                if s.chars().count() > 200 {
                    return Err(RingError::invalid_input(format!(
                        "slot '{name}' exceeds 200 chars"
                    )));
                }
                Value::String(s.to_owned())
            }
        };
        out.insert((*name).clone(), converted);
    }

    Ok(out)
}

pub async fn fill_args(
    llm: &dyn AgentLlm,
    step: &RecipeStepDef,
    schema_ctx: &SchemaCtx,
    prompt: &str,
    context_summary: &str,
    model_calls: &mut usize,
    model_used: &mut String,
) -> RingResult<Value> {
    fill_args_with_run_handles(
        llm,
        step,
        schema_ctx,
        prompt,
        context_summary,
        &ExtraFillHandles::default(),
        model_calls,
        model_used,
    )
    .await
}

/// Variant of [`fill_args`] accepting run artifacts/tables enums and loose-tool required-only rules.
#[allow(clippy::too_many_arguments)]
pub async fn fill_args_with_run_handles(
    llm: &dyn AgentLlm,
    step: &RecipeStepDef,
    schema_ctx: &SchemaCtx,
    prompt: &str,
    context_summary: &str,
    extra: &ExtraFillHandles,
    model_calls: &mut usize,
    model_used: &mut String,
) -> RingResult<Value> {
    if step.fill.is_empty() {
        return Ok(json!({}));
    }

    if step.tool == "email_read" && schema_ctx.messages.is_empty() {
        return Err(RingError::invalid_input("No matching email was found."));
    }

    if schema_ctx.handles.len() > MAX_HANDLES_PER_CALL
        && matches!(step.tool.as_str(), "move_files" | "copy_files")
        && step.fill == ["groups"]
    {
        return fill_args_chunked_groups(
            llm,
            step,
            schema_ctx,
            prompt,
            context_summary,
            model_calls,
            model_used,
        )
        .await;
    }

    let (val, _) = fill_args_single_with_tokens(
        llm,
        step,
        schema_ctx,
        prompt,
        context_summary,
        Some(extra),
        model_calls,
        model_used,
        None,
    )
    .await?;
    Ok(val)
}

#[allow(clippy::too_many_arguments)]
pub async fn fill_args_with_tokens(
    llm: &dyn AgentLlm,
    step: &RecipeStepDef,
    schema_ctx: &SchemaCtx,
    prompt: &str,
    context_summary: &str,
    model_calls: &mut usize,
    model_used: &mut String,
) -> RingResult<(Value, u32)> {
    fill_args_with_budget(
        llm,
        step,
        schema_ctx,
        prompt,
        context_summary,
        model_calls,
        model_used,
        None,
        None,
    )
    .await
}

#[allow(clippy::too_many_arguments)]
pub async fn fill_args_with_budget(
    llm: &dyn AgentLlm,
    step: &RecipeStepDef,
    schema_ctx: &SchemaCtx,
    prompt: &str,
    context_summary: &str,
    model_calls: &mut usize,
    model_used: &mut String,
    extra: Option<&ExtraFillHandles>,
    budget: Option<(&ChildBudget, u32)>,
) -> RingResult<(Value, u32)> {
    if step.fill.is_empty() {
        return Ok((json!({}), 0));
    }
    fill_args_single_with_tokens(
        llm,
        step,
        schema_ctx,
        prompt,
        context_summary,
        extra,
        model_calls,
        model_used,
        budget,
    )
    .await
}

async fn fill_args_chunked_groups(
    llm: &dyn AgentLlm,
    step: &RecipeStepDef,
    schema_ctx: &SchemaCtx,
    prompt: &str,
    context_summary: &str,
    model_calls: &mut usize,
    model_used: &mut String,
) -> RingResult<Value> {
    let all_keys: Vec<String> = schema_ctx.handles.keys().cloned().collect();
    let mut merged_groups: Vec<Value> = Vec::new();
    let mut prior_folders: Vec<String> = Vec::new();

    for chunk in all_keys.chunks(MAX_HANDLES_PER_CALL) {
        let mut sub_ctx = SchemaCtx::new();
        for k in chunk {
            if let Some(rec) = schema_ctx.handles.get(k) {
                sub_ctx.handles.insert(k.clone(), rec.clone());
            }
        }
        let mut chunk_summary = context_summary.to_owned();
        if !prior_folders.is_empty() {
            chunk_summary.push_str("\nExisting folders from earlier batches: ");
            chunk_summary.push_str(&prior_folders.join(", "));
        }
        let part = fill_args_single(
            llm,
            step,
            &sub_ctx,
            prompt,
            &chunk_summary,
            model_calls,
            model_used,
        )
        .await?;
        if let Some(arr) = part.get("groups").and_then(|v| v.as_array()) {
            for g in arr {
                if let Some(folder) = g.get("folder").and_then(|v| v.as_str()) {
                    if !prior_folders.iter().any(|f| f == folder) {
                        prior_folders.push(folder.to_owned());
                    }
                }
                merged_groups.push(g.clone());
            }
        }
    }

    Ok(json!({ "groups": merged_groups }))
}

async fn fill_args_single(
    llm: &dyn AgentLlm,
    step: &RecipeStepDef,
    schema_ctx: &SchemaCtx,
    prompt: &str,
    context_summary: &str,
    model_calls: &mut usize,
    model_used: &mut String,
) -> RingResult<Value> {
    let (val, _) = fill_args_single_with_tokens(
        llm,
        step,
        schema_ctx,
        prompt,
        context_summary,
        None,
        model_calls,
        model_used,
        None,
    )
    .await?;
    Ok(val)
}

#[allow(clippy::too_many_arguments)]
async fn fill_args_single_with_tokens(
    llm: &dyn AgentLlm,
    step: &RecipeStepDef,
    schema_ctx: &SchemaCtx,
    prompt: &str,
    context_summary: &str,
    extra: Option<&ExtraFillHandles>,
    model_calls: &mut usize,
    model_used: &mut String,
    budget: Option<(&ChildBudget, u32)>,
) -> RingResult<(Value, u32)> {
    let spec = find_tool(&step.tool).ok_or_else(|| {
        RingError::internal(format!("tool '{}' missing from catalogue", step.tool))
    })?;
    let full_schema = (spec.schema)(schema_ctx);
    let full_props = full_schema
        .get("properties")
        .and_then(|v| v.as_object())
        .ok_or_else(|| RingError::internal("tool schema missing properties"))?;
    let schema_required: Vec<String> = full_schema
        .get("required")
        .and_then(|v| v.as_array())
        .map(|arr| {
            arr.iter()
                .filter_map(|v| v.as_str().map(str::to_owned))
                .collect()
        })
        .unwrap_or_default();
    let use_schema_required = extra.is_some_and(|e| e.require_only_schema_required);

    let mut sub_props = Map::new();
    let mut sub_required = Vec::new();
    let mut required_names = Vec::new();
    for key in &step.fill {
        let mut prop = full_props
            .get(key)
            .ok_or_else(|| {
                RingError::invalid_input(format!(
                    "fill key '{key}' not in tool '{}' schema",
                    step.tool
                ))
            })?
            .clone();
        if key == "attachments" {
            if let Some(ext) = extra {
                let mut att_enum: Vec<Value> = schema_ctx
                    .handles
                    .iter()
                    .filter(|(_, r)| !r.is_dir)
                    .take(MAX_HANDLES_PER_CALL)
                    .map(|(h, _)| Value::String(h.clone()))
                    .collect();
                for art in &ext.artifacts {
                    let handle = if art.starts_with("artifact:/") {
                        art.clone()
                    } else {
                        format!("artifact:/{art}")
                    };
                    if !att_enum.iter().any(|v| v.as_str() == Some(handle.as_str())) {
                        att_enum.push(Value::String(handle));
                    }
                }
                if !att_enum.is_empty() {
                    if let Some(obj) = prop.as_object_mut() {
                        obj.insert("maxItems".into(), json!(att_enum.len().min(5)));
                        obj.insert(
                            "items".into(),
                            json!({ "type": "string", "enum": att_enum }),
                        );
                    }
                }
            }
        } else if key == "groups" && step.tool == "copy_files" {
            if let Some(ext) = extra {
                if !ext.artifacts.is_empty() {
                    let mut file_enum: Vec<Value> = schema_ctx
                        .file_handle_enum()
                        .unwrap_or_default()
                        .into_iter()
                        .map(Value::String)
                        .collect();
                    for art in &ext.artifacts {
                        let handle = if art.starts_with("artifact:/") {
                            art.clone()
                        } else {
                            format!("artifact:/{art}")
                        };
                        if !file_enum
                            .iter()
                            .any(|v| v.as_str() == Some(handle.as_str()))
                        {
                            file_enum.push(Value::String(handle));
                        }
                    }
                    if !file_enum.is_empty() {
                        if let Some(files_schema) = prop
                            .get_mut("items")
                            .and_then(|v| v.get_mut("properties"))
                            .and_then(|v| v.get_mut("files"))
                            .and_then(|v| v.as_object_mut())
                        {
                            files_schema.insert(
                                "items".into(),
                                json!({ "type": "string", "enum": file_enum }),
                            );
                        }
                    }
                }
            }
        }
        let require_key = !use_schema_required
            || schema_required.iter().any(|rk| rk == key)
            || (key == "attachments" && prop.get("items").and_then(|i| i.get("enum")).is_some());
        sub_props.insert(key.clone(), prop);
        if require_key {
            sub_required.push(Value::String(key.clone()));
            required_names.push(key.clone());
        }
    }

    let schema = json!({
        "type": "object",
        "required": sub_required,
        "additionalProperties": false,
        "properties": sub_props,
    });

    let hint = step.hint.as_deref().unwrap_or("");
    let user_msg = format!(
        "Tool: {}\nStep: {}\nHint: {}\nContext:\n{}\nUser prompt: {}",
        step.tool, step.title, hint, context_summary, prompt
    );

    let max_tokens = match step.tool.as_str() {
        "make_docx" | "email_draft" => ARGS_LONG_MAX_TOKENS,
        _ => ARGS_MAX_TOKENS,
    };
    let needs_paths = step.fill.iter().any(|k| {
        matches!(
            k.as_str(),
            "path" | "paths" | "root" | "dest" | "source" | "file" | "files"
        )
    });
    let mut user_msg_full = user_msg;
    let roots_banner: String = if needs_paths {
        let roots_list = if schema_ctx.available_roots.is_empty() {
            "downloads:/, documents:/, desktop:/, workspace:/".to_owned()
        } else {
            schema_ctx
                .available_roots
                .iter()
                .map(|r| format!("{r}:/"))
                .collect::<Vec<_>>()
                .join(", ")
        };
        format!("\nAvailable roots: {roots_list}")
    } else {
        String::new()
    };
    if !roots_banner.is_empty() {
        user_msg_full.push_str(&roots_banner);
    }
    if step.tool == "extract_fields" {
        user_msg_full.push_str(
            "\nFor extract_fields: specify ONE shared field per attribute (e.g. {\"name\":\"invoice_total\",\"type\":\"money\"}) applied identically to all files — never separate invoice1/invoice2 fields or sum/total fields; use type 'money' or 'number' for amounts.",
        );
    }
    let system_prompt = if needs_paths {
        SYSTEM_ARGS_WITH_PATHS
    } else {
        SYSTEM_ARGS
    };

    call_constrained_json_with_tokens(
        llm,
        ConstrainedSpec {
            schema_name: "args",
            system_prompt,
            user_prompt: &user_msg_full,
            schema,
            initial_max_tokens: max_tokens,
            budget,
        },
        model_calls,
        model_used,
        |val| validate_args_response(val, step, schema_ctx, extra, &required_names),
    )
    .await
}

fn reject_angle_placeholder(field: &str, val: &str) -> RingResult<()> {
    let trimmed = val.trim();
    if trimmed.contains('<') || trimmed.contains('>') {
        return Err(RingError::invalid_input(format!(
            "placeholder brackets are not allowed in '{field}'; use a real handle or root like downloads:/"
        )));
    }
    if trimmed.matches(':').count() > 1 {
        return Err(RingError::invalid_input(format!(
            "'{field}' must be ONE single handle or virtual path (never multiple paths separated by spaces or commas)"
        )));
    }
    Ok(())
}

fn validate_args_response(
    val: &Value,
    step: &RecipeStepDef,
    schema_ctx: &SchemaCtx,
    extra: Option<&ExtraFillHandles>,
    required_keys: &[String],
) -> RingResult<Value> {
    let obj = val
        .as_object()
        .ok_or_else(|| RingError::invalid_input("args output must be an object"))?;

    for k in obj.keys() {
        if !step.fill.iter().any(|fk| fk == k) {
            return Err(RingError::invalid_input(format!(
                "unexpected argument '{k}'"
            )));
        }
    }
    for req in required_keys {
        if !obj.contains_key(req) {
            return Err(RingError::invalid_input(format!(
                "missing required argument '{req}'"
            )));
        }
    }

    for path_key in ["path", "root", "dest", "source", "archive"] {
        if let Some(s) = obj.get(path_key).and_then(|v| v.as_str()) {
            reject_angle_placeholder(path_key, s)?;
        }
    }
    if let Some(roots) = schema_ctx.roots.as_deref() {
        match step.tool.as_str() {
            "search_files" | "find_duplicates" => {
                if let Some(s) = obj.get("root").and_then(|v| v.as_str()) {
                    validate_folder_vpath(roots, "root", s)?;
                }
            }
            "list_dir" => {
                if let Some(s) = obj.get("path").and_then(|v| v.as_str()) {
                    validate_folder_vpath(roots, "path", s)?;
                }
            }
            _ => {}
        }
    }
    if let Some(paths_arr) = obj.get("paths").and_then(|v| v.as_array()) {
        for p in paths_arr {
            if let Some(s) = p.as_str() {
                reject_angle_placeholder("paths", s)?;
            }
        }
    }

    let valid_handles = schema_ctx.file_handle_enum().unwrap_or_default();
    let check_handle = |h: &str| -> RingResult<()> {
        reject_angle_placeholder("file", h)?;
        if valid_handles.is_empty() {
            return Err(RingError::invalid_input("no file handles exist in run"));
        }
        if !valid_handles.iter().any(|vh| vh == h) {
            return Err(RingError::invalid_input(format!(
                "invalid file handle '{h}'"
            )));
        }
        Ok(())
    };

    match step.tool.as_str() {
        "move_files" | "copy_files" => {
            if let Some(groups) = obj.get("groups") {
                let arr = groups
                    .as_array()
                    .ok_or_else(|| RingError::invalid_input("'groups' must be an array"))?;
                if arr.is_empty() || arr.len() > 40 {
                    return Err(RingError::invalid_input("'groups' must have 1..=40 items"));
                }
                for g in arr {
                    let gm = g
                        .as_object()
                        .ok_or_else(|| RingError::invalid_input("group must be an object"))?;
                    let folder = gm
                        .get("folder")
                        .and_then(|v| v.as_str())
                        .ok_or_else(|| RingError::invalid_input("group missing 'folder'"))?;
                    if folder.chars().count() > 80 {
                        return Err(RingError::invalid_input("group folder exceeds 80 chars"));
                    }
                    let files = gm
                        .get("files")
                        .and_then(|v| v.as_array())
                        .ok_or_else(|| RingError::invalid_input("group missing 'files'"))?;
                    if files.is_empty() || files.len() > 200 {
                        return Err(RingError::invalid_input(
                            "group files must have 1..=200 items",
                        ));
                    }
                    for f in files {
                        let s = f.as_str().ok_or_else(|| {
                            RingError::invalid_input("file handle must be string")
                        })?;
                        if step.tool == "copy_files" {
                            if let Some(art_id) = s.strip_prefix("artifact:/") {
                                let known_artifact = extra.is_some_and(|ext| {
                                    ext.artifacts.iter().any(|item| item == art_id || item == s)
                                });
                                if !known_artifact {
                                    return Err(RingError::invalid_input(format!(
                                        "invalid artifact handle '{s}'"
                                    )));
                                }
                                continue;
                            }
                        }
                        check_handle(s)?;
                    }
                }
            }
        }
        "rename_files" => {
            if let Some(renames) = obj.get("renames") {
                let arr = renames
                    .as_array()
                    .ok_or_else(|| RingError::invalid_input("'renames' must be an array"))?;
                if arr.is_empty() || arr.len() > 100 {
                    return Err(RingError::invalid_input(
                        "'renames' must have 1..=100 items",
                    ));
                }
                for item in arr {
                    let m = item
                        .as_object()
                        .ok_or_else(|| RingError::invalid_input("rename item must be object"))?;
                    let file = m
                        .get("file")
                        .and_then(|v| v.as_str())
                        .ok_or_else(|| RingError::invalid_input("rename item missing 'file'"))?;
                    check_handle(file)?;
                    let new_name = m.get("new_name").and_then(|v| v.as_str()).ok_or_else(|| {
                        RingError::invalid_input("rename item missing 'new_name'")
                    })?;
                    if new_name.is_empty() || new_name.chars().count() > 120 {
                        return Err(RingError::invalid_input("new_name must be 1..=120 chars"));
                    }
                }
            }
        }
        "trash_files" => {
            if let Some(files) = obj.get("files") {
                let arr = files
                    .as_array()
                    .ok_or_else(|| RingError::invalid_input("'files' must be an array"))?;
                if arr.is_empty() || arr.len() > 200 {
                    return Err(RingError::invalid_input("'files' must have 1..=200 items"));
                }
                for f in arr {
                    let s = f
                        .as_str()
                        .ok_or_else(|| RingError::invalid_input("file handle must be string"))?;
                    check_handle(s)?;
                }
            }
        }
        "email_read" => {
            if let Some(msg_h) = obj.get("message").and_then(|v| v.as_str()) {
                let valid_msgs = schema_ctx.message_handle_enum().unwrap_or_default();
                if valid_msgs.is_empty() || !valid_msgs.iter().any(|m| m == msg_h) {
                    return Err(RingError::invalid_input(format!(
                        "invalid message handle '{msg_h}'"
                    )));
                }
            }
        }
        "email_draft" => {
            if let Some(to_arr) = obj.get("to").and_then(|v| v.as_array()) {
                if to_arr.is_empty() || to_arr.len() > 5 {
                    return Err(RingError::invalid_input("'to' must have 1..=5 items"));
                }
            }
            if let Some(atts) = obj.get("attachments").and_then(|v| v.as_array()) {
                let max_items = extra
                    .map(|ext| {
                        let count = schema_ctx.handles.values().filter(|r| !r.is_dir).count()
                            + ext.artifacts.len();
                        if count == 0 {
                            5
                        } else {
                            count.min(5)
                        }
                    })
                    .unwrap_or(5);
                if atts.len() > max_items {
                    return Err(RingError::invalid_input(format!(
                        "'attachments' must have at most {max_items} items"
                    )));
                }
                for a in atts {
                    let s = a
                        .as_str()
                        .ok_or_else(|| RingError::invalid_input("attachment must be string"))?;
                    if let Some(art_id) = s.strip_prefix("artifact:/") {
                        let known_artifact = extra.is_some_and(|ext| {
                            ext.artifacts.iter().any(|item| item == art_id || item == s)
                        });
                        if !known_artifact {
                            return Err(RingError::invalid_input(format!(
                                "invalid artifact attachment handle '{s}'"
                            )));
                        }
                    } else {
                        check_handle(s)?;
                    }
                }
            }
        }
        "email_send" => {
            if let Some(draft_id) = obj.get("draft").and_then(|v| v.as_str()) {
                if !schema_ctx.drafts.is_empty() && !schema_ctx.drafts.iter().any(|d| d == draft_id)
                {
                    return Err(RingError::invalid_input(format!(
                        "invalid draft handle '{draft_id}'"
                    )));
                }
            }
        }
        "read_document" | "extract_table" => {
            if let Some(file_s) = obj.get("file").and_then(|v| v.as_str()) {
                reject_angle_placeholder("file", file_s)?;
                let extracted = extract_artifact_or_doc_ref(file_s);
                let normalized = extracted.as_deref().unwrap_or(file_s);
                if FileRef::is_handle_str(normalized) {
                    check_handle(normalized)?;
                } else if !normalized.starts_with("artifact:/")
                    && !normalized.starts_with("artifacts:/")
                {
                    VPath::parse_syntax(normalized)?;
                }
            }
        }
        "archive_files" | "extract_fields" => {
            let mut file_count = 0usize;
            if let Some(files) = obj.get("files") {
                let arr = files
                    .as_array()
                    .ok_or_else(|| RingError::invalid_input("'files' must be an array"))?;
                let max_files = if step.tool == "extract_fields" {
                    40
                } else {
                    200
                };
                if arr.is_empty() || arr.len() > max_files {
                    return Err(RingError::invalid_input(format!(
                        "'files' must have 1..={max_files} items"
                    )));
                }
                file_count = arr.len();
                for f in arr {
                    let s = f
                        .as_str()
                        .ok_or_else(|| RingError::invalid_input("file handle must be string"))?;
                    if step.tool == "extract_fields" {
                        if let Some(art_id) = s.strip_prefix("artifact:/") {
                            let known_artifact = extra.is_some_and(|ext| {
                                ext.artifacts.iter().any(|item| item == art_id || item == s)
                            });
                            if !known_artifact {
                                return Err(RingError::invalid_input(format!(
                                    "invalid artifact handle '{s}'"
                                )));
                            }
                            continue;
                        }
                    }
                    check_handle(s)?;
                }
            }
            if step.tool == "extract_fields" {
                if let Some(fields_arr) = obj.get("fields").and_then(|v| v.as_array()) {
                    let mut stems = Vec::with_capacity(fields_arr.len());
                    for item in fields_arr {
                        let Some(fm) = item.as_object() else { continue };
                        let fname = fm.get("name").and_then(|v| v.as_str()).unwrap_or("");
                        let ftype = fm.get("type").and_then(|v| v.as_str()).unwrap_or("");
                        let fdesc = fm.get("description").and_then(|v| v.as_str()).unwrap_or("");
                        let stem: String = fname
                            .chars()
                            .filter(|c| !c.is_ascii_digit())
                            .collect::<String>()
                            .replace("__", "_");
                        if file_count > 1
                            && (fname.contains("sum")
                                || fname == "total_sum"
                                || fname == "grand_total"
                                || stems.iter().any(|s| s == &stem))
                        {
                            return Err(RingError::invalid_input(
                                "use ONE shared field (e.g. {\"name\":\"invoice_total\",\"type\":\"money\"}) applied across all files, not per-file or summary fields",
                            ));
                        }
                        stems.push(stem);
                        let low_name = fname.to_ascii_lowercase();
                        let low_desc = fdesc.to_ascii_lowercase();
                        let is_amount = [
                            "total", "amount", "price", "cost", "sum", "balance", "subtotal",
                            "rms", "reading",
                        ]
                        .iter()
                        .any(|kw| low_name.contains(kw) || low_desc.contains(kw));
                        if ftype == "string" && is_amount {
                            return Err(RingError::invalid_input(format!(
                                "field '{fname}' asks for a monetary or numeric value — set type to 'money' or 'number', not 'string'"
                            )));
                        }
                    }
                }
            }
        }
        "table_to_xlsx" => {
            if let Some(tbl) = obj.get("table").and_then(|v| v.as_str()) {
                let valid_tables = schema_ctx.table_handle_enum().unwrap_or_default();
                if valid_tables.is_empty() || !valid_tables.iter().any(|t| t == tbl) {
                    return Err(RingError::invalid_input(format!(
                        "invalid table handle '{tbl}'"
                    )));
                }
            }
        }
        "ask_agent" => {
            if let Some(bot_id) = obj.get("bot_id").and_then(|v| v.as_str()) {
                if !schema_ctx.allowed_bots.is_empty()
                    && !schema_ctx.allowed_bots.iter().any(|b| b == bot_id)
                {
                    return Err(RingError::invalid_input(format!(
                        "invalid delegation bot_id '{bot_id}'"
                    )));
                }
            }
            if let Some(task) = obj.get("task").and_then(|v| v.as_str()) {
                if task.trim().is_empty() || task.chars().count() > 400 {
                    return Err(RingError::invalid_input(
                        "ask_agent task must be 1..=400 chars",
                    ));
                }
                if task_is_tool_echo(task, "ask_agent") {
                    return Err(RingError::invalid_input(
                        "ask_agent task must describe the delegated work, not repeat the tool name",
                    ));
                }
            }
        }
        "notify_user" => {
            if let Some(title) = obj.get("title").and_then(|v| v.as_str()) {
                if title.trim().is_empty() || title.chars().count() > 60 {
                    return Err(RingError::invalid_input(
                        "notify_user title must be 1..=60 chars",
                    ));
                }
            }
        }
        "memory_save" => {
            if let Some(kind) = obj.get("kind").and_then(|v| v.as_str()) {
                if !matches!(kind, "fact" | "project_folder" | "preference") {
                    return Err(RingError::invalid_input(format!(
                        "invalid memory_save kind '{kind}'"
                    )));
                }
            }
            if let Some(key) = obj.get("key").and_then(|v| v.as_str()) {
                if key.trim().is_empty() || key.chars().count() > 60 {
                    return Err(RingError::invalid_input(
                        "memory_save key must be 1..=60 chars",
                    ));
                }
            }
            if let Some(val_str) = obj.get("value").and_then(|v| v.as_str()) {
                if val_str.trim().is_empty() || val_str.chars().count() > 300 {
                    return Err(RingError::invalid_input(
                        "memory_save value must be 1..=300 chars",
                    ));
                }
                if obj.get("kind").and_then(|v| v.as_str()) == Some("project_folder") {
                    reject_angle_placeholder("value", val_str)?;
                    VPath::parse_syntax(val_str.trim())?;
                }
            }
        }
        _ => {}
    }

    Ok(val.clone())
}

const PLANNER_MAX_ITEMS: usize = 6;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ChildPlanEntry {
    pub use_tool: String,
    pub intent: String,
}

pub type PlanEntry = ChildPlanEntry;

fn build_plan_schema(catalogue: &[String], max_items: usize) -> (Value, Vec<Value>) {
    let mut enum_vals: Vec<Value> = catalogue.iter().map(|t| Value::String(t.clone())).collect();
    if !catalogue.iter().any(|t| t == "cannot_do") {
        enum_vals.push(Value::String("cannot_do".to_owned()));
    }
    let schema = json!({
        "type": "object",
        "required": ["steps"],
        "additionalProperties": false,
        "properties": {
            "steps": {
                "type": "array",
                "minItems": 1,
                "maxItems": max_items,
                "items": {
                    "type": "object",
                    "required": ["use", "intent"],
                    "additionalProperties": false,
                    "properties": {
                        "use": { "type": "string", "enum": enum_vals },
                        "intent": { "type": "string", "maxLength": 160 }
                    }
                }
            }
        }
    });
    (schema, enum_vals)
}

pub fn tool_description(name: &str) -> &'static str {
    match name {
        "ask_agent" => "give one part of the job to another coworker and get their report",
        "archive_files" => "archive selected files under an available root",
        "check_back" => "schedule a reminder to check back later",
        "compare_periods" => "compare scoped operational periods",
        "company_search" => "search the company knowledge vault",
        "contacts_lookup" => "look up a person's saved contact details",
        "copy_files" => "copy selected files between available roots",
        "daemon_status" => "inspect Ring daemon status and configured storage roots",
        "email_draft" => "prepare a verified email draft for approval",
        "email_read" => "read a selected email message",
        "email_search" => "search the mailbox",
        "email_send" => "send an approved email draft",
        "entity_history" => "inspect the history of a company entity",
        "extract_fields" => "pull the same named fields out of many documents, such as invoices, into one table",
        "extract_table" => "take a table out of a document so it can be exported",
        "facts_at" => "look up scoped company facts at a point in time",
        "find_duplicates" => "find duplicate files under available roots",
        "kb_search" => "search inside documents the user has indexed; for a file on disk use search_files",
        "list_dir" => "list entries inside a folder",
        "make_dir" => "create a folder under an available root",
        "make_docx" => "create a Word document; only when the user wants a document or file",
        "make_pptx" => "create a PowerPoint artifact",
        "make_xlsx" => "create an Excel spreadsheet; only when the user wants a spreadsheet or file",
        "memory_save" => "save an approved memory for future runs",
        "move_files" => "move selected files between available roots",
        "notify_user" => "create an in-app notification for the user",
        "calc_table" => "do exact maths on a CSV, Excel file or document table: total, average, compare groups, filter",
        "read_document" => "open a file and read its text; a file name alone is enough",
        "read_note" => "read a company vault note by path within caller access",
        "rename_files" => "rename selected files",
        "run_cancel" => "cancel an active Ring run owned by the user",
        "run_resume" => "resume an interrupted Ring run owned by the user",
        "runs_list" => "list active and recent Ring runs for this user",
        "routine_create" => "create a scheduled Ring routine",
        "search_files" => "find files by name, type or text inside them; root is one folder, roots adds more",
        "series_query" => "query a scoped company metric series",
        "table_to_xlsx" => "export an extracted table handle as an Excel artifact",
        "telemetry_query" => "query scoped operational telemetry and plant metrics",
        "telemetry_record" => "record a structured operational telemetry event",
        "trash_files" => "move selected files to the recoverable trash area",
        "undo_last" => "undo a recent file operation journal",
        "verify_calculation" => "verify a supplied calculation against scoped source data",
        "brief_ask" => "ask a scoped question about company information",
        _ => "use this Ring tool for the requested task",
    }
}

fn format_plan_catalogue(enum_vals: &[Value], recipe_descriptions: &[(String, String)]) -> String {
    let mut out = String::new();
    for entry in enum_vals {
        let Some(name) = entry.as_str() else {
            continue;
        };
        if let Some((_, desc)) = recipe_descriptions.iter().find(|(id, _)| id == name) {
            out.push_str(&format!("- {name} (recipe): {desc}\n"));
            continue;
        }
        let line = if name == "cannot_do" {
            "- cannot_do: use ONLY for any part no other entry can perform; state what cannot be done in `intent`\n".to_owned()
        } else {
            format!("- {name} (tool): {}\n", tool_description(name))
        };
        out.push_str(&line);
    }
    out
}

/// C8.1 `plan` (planner route / replan): returns ordered `{use, intent}` entries.
#[allow(clippy::too_many_arguments)]
pub async fn call_plan(
    llm: &dyn AgentLlm,
    prompt: &str,
    recipe_descriptions: &[(String, String)],
    catalogue: &[String],
    retry_or_replan_context: Option<&str>,
    memory_section: Option<&str>,
    model_calls: &mut usize,
    model_used: &mut String,
) -> RingResult<Vec<PlanEntry>> {
    let (schema, enum_vals) = build_plan_schema(catalogue, PLANNER_MAX_ITEMS);
    let options_desc = format_plan_catalogue(&enum_vals, recipe_descriptions);

    let mut user_msg = format!(
        "Allowed `use` entries (prefer a recipe when it fits; combine steps in execution order):\n{options_desc}\nUser prompt: {prompt}"
    );
    if let Some(extra) = retry_or_replan_context {
        if !extra.trim().is_empty() {
            user_msg.push_str("\nContext:\n");
            user_msg.push_str(extra);
        }
    }
    let system_prompt = match memory_section.map(str::trim).filter(|s| !s.is_empty()) {
        Some(mem) => std::borrow::Cow::Owned(format!("{SYSTEM_PLAN}\n\nMemory:\n{mem}")),
        None => std::borrow::Cow::Borrowed(SYSTEM_PLAN),
    };

    let (entries, _) = call_constrained_json_with_tokens(
        llm,
        ConstrainedSpec {
            schema_name: "plan",
            system_prompt: &system_prompt,
            user_prompt: &user_msg,
            schema,
            initial_max_tokens: PLAN_MAX_TOKENS,
            budget: None,
        },
        model_calls,
        model_used,
        |val| validate_plan_entries(val, catalogue, PLANNER_MAX_ITEMS),
    )
    .await?;
    Ok(entries)
}

/// C8.1 `plan_child`: restricted to the child persona's read/artifact catalogue (+ optional
/// `ask_agent` when `depth < max_depth`), max 4 steps, always includes `cannot_do`.
#[allow(clippy::too_many_arguments)]
pub async fn plan_child(
    llm: &dyn AgentLlm,
    bot: &RingBotPersona,
    task: &str,
    inputs_summary: &str,
    catalogue: &[String],
    model_calls: &mut usize,
    model_used: &mut String,
) -> RingResult<(Vec<ChildPlanEntry>, u32)> {
    plan_child_with_budget(
        llm,
        bot,
        task,
        inputs_summary,
        catalogue,
        model_calls,
        model_used,
        None,
    )
    .await
}

#[allow(clippy::too_many_arguments)]
pub async fn plan_child_with_budget(
    llm: &dyn AgentLlm,
    bot: &RingBotPersona,
    task: &str,
    inputs_summary: &str,
    catalogue: &[String],
    model_calls: &mut usize,
    model_used: &mut String,
    budget: Option<(&ChildBudget, u32)>,
) -> RingResult<(Vec<ChildPlanEntry>, u32)> {
    let (schema, enum_vals) = build_plan_schema(catalogue, CHILD_MAX_STEPS);

    let tools_desc = format_plan_catalogue(&enum_vals, &[]);
    let ctx_text = if inputs_summary.trim().is_empty() {
        "No file handles are attached yet. If the task names or needs local files and search_files is available, call search_files on a folder root (workspace:/, downloads:/, documents:/, or desktop:/) first instead of inventing filenames. If the task is conceptual or no matching files exist, use cannot_do rather than guessing paths."
    } else {
        inputs_summary
    };
    let user_msg = format!(
        "Role: {} ({})\nPersona: {}\nAvailable tools:\n{}\nTask: {}\nContext:\n{}",
        bot.id,
        bot.name,
        bot.system_prompt.trim(),
        tools_desc.trim_end(),
        task,
        ctx_text
    );

    call_constrained_json_with_tokens(
        llm,
        ConstrainedSpec {
            schema_name: "plan",
            system_prompt: SYSTEM_PLAN_CHILD,
            user_prompt: &user_msg,
            schema,
            initial_max_tokens: PLAN_MAX_TOKENS,
            budget,
        },
        model_calls,
        model_used,
        |val| validate_plan_entries(val, catalogue, CHILD_MAX_STEPS),
    )
    .await
}

fn validate_plan_entries(
    val: &Value,
    catalogue: &[String],
    max_items: usize,
) -> RingResult<Vec<PlanEntry>> {
    let obj = val
        .as_object()
        .ok_or_else(|| RingError::invalid_input("plan output must be an object"))?;
    let steps = obj
        .get("steps")
        .and_then(|v| v.as_array())
        .ok_or_else(|| RingError::invalid_input("plan missing 'steps' array"))?;
    if steps.is_empty() || steps.len() > max_items {
        return Err(RingError::invalid_input(format!(
            "plan must have 1..={max_items} steps"
        )));
    }
    let mut out = Vec::with_capacity(steps.len());
    for st in steps {
        let sm = st
            .as_object()
            .ok_or_else(|| RingError::invalid_input("plan step must be an object"))?;
        let use_tool = sm
            .get("use")
            .and_then(|v| v.as_str())
            .ok_or_else(|| RingError::invalid_input("plan step missing 'use'"))?;
        if use_tool != "cannot_do" && !catalogue.iter().any(|c| c == use_tool) {
            return Err(RingError::invalid_input(format!(
                "tool '{use_tool}' is not in allowed catalogue"
            )));
        }
        let intent = sm
            .get("intent")
            .and_then(|v| v.as_str())
            .ok_or_else(|| RingError::invalid_input("plan step missing 'intent'"))?;
        if intent.chars().count() > 160 {
            return Err(RingError::invalid_input(
                "plan step intent exceeds 160 chars",
            ));
        }
        if task_is_tool_echo(intent, use_tool) {
            return Err(RingError::invalid_input(format!(
                "plan step intent must describe the work, not repeat the tool name '{use_tool}'"
            )));
        }
        out.push(PlanEntry {
            use_tool: use_tool.to_owned(),
            intent: intent.to_owned(),
        });
    }
    Ok(out)
}

/// C8.6 `report`: structured [`AgentReport`] at the end of a delegated child run.
/// `tables`, `artifacts`, and `facts` are populated by Rust code only, never by the model.
#[allow(clippy::too_many_arguments)]
pub async fn call_child_report(
    llm: &dyn AgentLlm,
    bot: &RingBotPersona,
    task: &str,
    evidence_summary: &str,
    remaining_so_far: &[String],
    model_calls: &mut usize,
    model_used: &mut String,
) -> RingResult<(AgentReport, u32)> {
    call_child_report_with_budget(
        llm,
        bot,
        task,
        evidence_summary,
        remaining_so_far,
        model_calls,
        model_used,
        None,
    )
    .await
}

#[allow(clippy::too_many_arguments)]
pub async fn call_child_report_with_budget(
    llm: &dyn AgentLlm,
    bot: &RingBotPersona,
    task: &str,
    evidence_summary: &str,
    remaining_so_far: &[String],
    model_calls: &mut usize,
    model_used: &mut String,
    budget: Option<(&ChildBudget, u32)>,
) -> RingResult<(AgentReport, u32)> {
    let schema = json!({
        "type": "object",
        "required": ["summary", "findings", "remaining"],
        "additionalProperties": false,
        "properties": {
            "summary": { "type": "string", "minLength": 1, "maxLength": 1500 },
            "findings": {
                "type": "array",
                "maxItems": 8,
                "items": {
                    "type": "object",
                    "required": ["claim", "source"],
                    "additionalProperties": false,
                    "properties": {
                        "claim": { "type": "string", "maxLength": 300 },
                        "source": { "type": "string", "maxLength": 200 }
                    }
                }
            },
            "remaining": {
                "type": "array",
                "maxItems": 5,
                "items": { "type": "string", "maxLength": 200 }
            }
        }
    });

    let rem_txt = if remaining_so_far.is_empty() {
        "none".to_owned()
    } else {
        remaining_so_far.join("; ")
    };
    let user_msg = format!(
        "Role: {} ({})\nTask: {}\nKnown remaining: {}\nStep outputs:\n{}\nIf Step outputs is empty and the task is a general writing/drafting/creative request, put the actual finished deliverable (e.g. the email or story) directly in `summary` and keep `findings` empty.",
        bot.id, bot.name, task, rem_txt, evidence_summary
    );

    call_constrained_json_with_tokens(
        llm,
        ConstrainedSpec {
            schema_name: "report",
            system_prompt: SYSTEM_REPORT,
            user_prompt: &user_msg,
            schema,
            initial_max_tokens: REPORT_MAX_TOKENS,
            budget,
        },
        model_calls,
        model_used,
        validate_child_report,
    )
    .await
}

fn validate_child_report(val: &Value) -> RingResult<AgentReport> {
    let obj = val
        .as_object()
        .ok_or_else(|| RingError::invalid_input("report output must be an object"))?;
    let summary = obj
        .get("summary")
        .and_then(|v| v.as_str())
        .ok_or_else(|| RingError::invalid_input("report missing 'summary'"))?;
    if summary.trim().is_empty() || summary.chars().count() > 1500 {
        return Err(RingError::invalid_input(
            "report summary must be 1..=1500 chars",
        ));
    }
    let findings_arr = obj
        .get("findings")
        .and_then(|v| v.as_array())
        .ok_or_else(|| RingError::invalid_input("report missing 'findings'"))?;
    if findings_arr.len() > 8 {
        return Err(RingError::invalid_input("report findings exceeds 8 items"));
    }
    let mut findings = Vec::with_capacity(findings_arr.len());
    for f in findings_arr {
        let fm = f
            .as_object()
            .ok_or_else(|| RingError::invalid_input("finding must be an object"))?;
        let claim = fm
            .get("claim")
            .and_then(|v| v.as_str())
            .ok_or_else(|| RingError::invalid_input("finding missing 'claim'"))?;
        let source = fm
            .get("source")
            .and_then(|v| v.as_str())
            .ok_or_else(|| RingError::invalid_input("finding missing 'source'"))?;
        findings.push(AgentFinding {
            claim: claim.to_owned(),
            source: source.to_owned(),
        });
    }
    let rem_arr = obj
        .get("remaining")
        .and_then(|v| v.as_array())
        .ok_or_else(|| RingError::invalid_input("report missing 'remaining'"))?;
    if rem_arr.len() > 5 {
        return Err(RingError::invalid_input("report remaining exceeds 5 items"));
    }
    let mut remaining = Vec::with_capacity(rem_arr.len());
    for r in rem_arr {
        let s = r
            .as_str()
            .ok_or_else(|| RingError::invalid_input("remaining entry must be string"))?;
        remaining.push(s.to_owned());
    }

    Ok(AgentReport {
        ok: true,
        summary: summary.to_owned(),
        findings,
        tables: Vec::new(),
        artifacts: Vec::new(),
        remaining,
        facts: BTreeMap::new(),
        error: None,
    })
}

pub async fn call_prose(
    llm: &dyn AgentLlm,
    user_prompt: &str,
    facts: &BTreeMap<String, String>,
    context_text: &str,
    delta_tx: mpsc::UnboundedSender<String>,
    model_calls: &mut usize,
    model_used: &mut String,
) -> RingResult<String> {
    call_prose_with_feedback(
        llm,
        user_prompt,
        facts,
        context_text,
        None,
        delta_tx,
        model_calls,
        model_used,
    )
    .await
}

#[allow(clippy::too_many_arguments)]
pub async fn call_prose_with_feedback(
    llm: &dyn AgentLlm,
    user_prompt: &str,
    facts: &BTreeMap<String, String>,
    context_text: &str,
    retry_feedback: Option<&str>,
    delta_tx: mpsc::UnboundedSender<String>,
    model_calls: &mut usize,
    model_used: &mut String,
) -> RingResult<String> {
    let (text, _) = call_prose_with_usage(
        llm,
        user_prompt,
        facts,
        context_text,
        retry_feedback,
        delta_tx,
        model_calls,
        model_used,
    )
    .await?;
    Ok(text)
}

#[derive(Debug, Clone, Default)]
pub struct ProsePromptLayout<'a> {
    pub persona: Option<&'a RingBotPersona>,
    pub glossary: Option<&'a RoleTemplateGlossary>,
    pub memory_section: Option<&'a str>,
    pub now_local: Option<&'a str>,
}

#[allow(clippy::too_many_arguments)]
pub async fn call_prose_with_usage(
    llm: &dyn AgentLlm,
    user_prompt: &str,
    facts: &BTreeMap<String, String>,
    context_text: &str,
    retry_feedback: Option<&str>,
    delta_tx: mpsc::UnboundedSender<String>,
    model_calls: &mut usize,
    model_used: &mut String,
) -> RingResult<(String, Option<TokenUsage>)> {
    call_prose_with_layout(
        llm,
        user_prompt,
        facts,
        context_text,
        retry_feedback,
        None,
        delta_tx,
        model_calls,
        model_used,
    )
    .await
}

#[allow(clippy::too_many_arguments)]
pub async fn call_prose_with_layout(
    llm: &dyn AgentLlm,
    user_prompt: &str,
    facts: &BTreeMap<String, String>,
    context_text: &str,
    retry_feedback: Option<&str>,
    layout: Option<&ProsePromptLayout<'_>>,
    delta_tx: mpsc::UnboundedSender<String>,
    model_calls: &mut usize,
    model_used: &mut String,
) -> RingResult<(String, Option<TokenUsage>)> {
    let default_lead = RingBotPersona {
        id: "lead".to_owned(),
        name: "Ring Lead".to_owned(),
        description: "On-device coordinator.".to_owned(),
        system_prompt: "Synthesize grounded answers from local evidence and tool outputs."
            .to_owned(),
        persona: "Calm, direct coordinator. Cites sources.".to_owned(),
        role_template: "lead".to_owned(),
        avatar_color: "teal".to_owned(),
        avatar_glyph: "monogram".to_owned(),
        greeting: "Ready when you are.".to_owned(),
        memory_cap_chars: 2400,
        ring_tools: Vec::new(),
    };
    let active_persona = layout.and_then(|l| l.persona).unwrap_or(&default_lead);
    let glossary = layout.and_then(|l| l.glossary);
    let sys_prompt = build_cache_stable_system_prompt(active_persona, SYSTEM_PROSE, glossary);

    let mut user_msg = String::new();
    if !facts.is_empty() {
        user_msg.push_str("Available facts (write {{name}} wherever you state one of these values; never type a number yourself):\n");
        for (k, v) in facts {
            user_msg.push_str(&format!("{k} = {v}\n"));
        }
        user_msg.push('\n');
    }
    if let Some(mem) = layout
        .and_then(|l| l.memory_section)
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        user_msg.push_str(&format!("<memory>\n{mem}\n</memory>\n\n"));
    }
    if !context_text.trim().is_empty() {
        user_msg.push_str(&format!(
            "<context>\n{}\n</context>\n\n",
            context_text.trim()
        ));
    }
    if let Some(now) = layout
        .and_then(|l| l.now_local)
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        user_msg.push_str(&format!("<now>{now}</now>\n\n"));
    }
    if user_msg.is_empty() {
        user_msg.push_str(user_prompt);
    } else {
        user_msg.push_str(&format!("User prompt: {user_prompt}"));
    }
    if let Some(fb) = retry_feedback.map(str::trim).filter(|s| !s.is_empty()) {
        user_msg.push_str(&format!("\n\nCorrection needed: {fb}"));
    }

    let messages = vec![
        ChatMessage::new(ChatRole::System, sys_prompt),
        ChatMessage::new(ChatRole::User, user_msg),
    ];
    let opts = CompletionOptions {
        max_tokens: Some(PROSE_MAX_TOKENS),
        temperature: Some(0.0),
        tools: Vec::new(),
        json_schema: None,
        timeout_ms: None,
        enable_thinking: None,
        ..CompletionOptions::default()
    };

    let resp = llm
        .stream_completion(ModelRole::Reasoning, messages, opts, delta_tx)
        .await
        .map_err(RingError::from)?;
    *model_calls += 1;
    if !resp.model.is_empty() {
        *model_used = resp.model;
    }
    Ok((resp.content, resp.usage))
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ExtractFieldClaimSpec {
    pub name: String,
    pub field_type: String,
    pub description: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ExtractedFieldClaim {
    pub value: Option<String>,
    pub quote: Option<String>,
}

/// Constrained C8.4 field extraction call for a single document (one property per field).
pub async fn call_extract_fields(
    llm: &dyn AgentLlm,
    file_label: &str,
    text: &str,
    fields: &[ExtractFieldClaimSpec],
    model_calls: &mut usize,
    model_used: &mut String,
) -> RingResult<BTreeMap<String, ExtractedFieldClaim>> {
    if fields.is_empty() {
        return Err(RingError::invalid_input(
            "extract_fields requires at least one field",
        ));
    }
    let clipped = clip_extract_text_4000(text);

    let mut props = Map::new();
    let mut required = Vec::with_capacity(fields.len());
    let mut fields_desc = String::new();
    for f in fields {
        required.push(Value::String(f.name.clone()));
        let value_schema = if matches!(f.field_type.as_str(), "number" | "money") {
            json!({ "type": ["number", "null"] })
        } else {
            json!({ "type": ["string", "null"], "maxLength": 200 })
        };
        props.insert(
            f.name.clone(),
            json!({
                "type": "object",
                "required": ["value", "quote"],
                "additionalProperties": false,
                "properties": {
                    "value": value_schema,
                    "quote": { "type": ["string", "null"], "maxLength": 160 }
                }
            }),
        );
        fields_desc.push_str(&format!("- {} ({})", f.name, f.field_type));
        if let Some(desc) = f.description.as_deref() {
            fields_desc.push_str(&format!(": {desc}"));
        }
        fields_desc.push('\n');
    }

    let schema = json!({
        "type": "object",
        "required": required,
        "additionalProperties": false,
        "properties": props,
    });
    let user_msg = format!("File: {file_label}\nFields:\n{fields_desc}\nDocument text:\n{clipped}");
    let max_tokens = (fields.len() as u32).saturating_mul(60).saturating_add(60);

    call_constrained_json(
        llm,
        ConstrainedSpec {
            schema_name: "extract",
            system_prompt: SYSTEM_EXTRACT,
            user_prompt: &user_msg,
            schema,
            initial_max_tokens: max_tokens,
            budget: None,
        },
        model_calls,
        model_used,
        |val| validate_extract_response(val, fields),
    )
    .await
}

fn validate_extract_response(
    val: &Value,
    fields: &[ExtractFieldClaimSpec],
) -> RingResult<BTreeMap<String, ExtractedFieldClaim>> {
    let obj = val
        .as_object()
        .ok_or_else(|| RingError::invalid_input("extract output must be an object"))?;
    let mut out = BTreeMap::new();
    for f in fields {
        let entry = obj
            .get(&f.name)
            .and_then(|v| v.as_object())
            .ok_or_else(|| {
                RingError::invalid_input(format!("missing extracted field '{}'", f.name))
            })?;
        let value = match entry.get("value") {
            Some(Value::String(s)) => Some(s.clone()),
            Some(Value::Number(n)) => Some(n.to_string()),
            Some(Value::Null) => None,
            _ => {
                return Err(RingError::invalid_input(format!(
                    "field '{}' value must be string, number, or null",
                    f.name
                )));
            }
        };
        let quote = match entry.get("quote") {
            Some(Value::String(s)) => Some(s.clone()),
            Some(Value::Null) => None,
            _ => {
                return Err(RingError::invalid_input(format!(
                    "field '{}' quote must be string or null",
                    f.name
                )));
            }
        };
        if let Some(q) = quote.as_deref().map(str::trim).filter(|q| !q.is_empty()) {
            let raw_val = value.as_deref().map(str::trim).unwrap_or("");
            if raw_val.is_empty() {
                return Err(RingError::invalid_input(format!(
                    "field '{}' has quote '{}' but empty value; put the extracted datum in 'value'",
                    f.name, q
                )));
            }
            if (raw_val.contains('(') && !q.contains('('))
                || raw_val.to_ascii_lowercase().contains("strconv")
            {
                return Err(RingError::invalid_input(format!(
                    "field '{}' value must be plain extracted text/number, not code ('{raw_val}')",
                    f.name
                )));
            }
            if matches!(f.field_type.as_str(), "number" | "money")
                && !raw_val.bytes().any(|b| b.is_ascii_digit())
            {
                return Err(RingError::invalid_input(format!(
                    "numeric field '{}' value '{raw_val}' must contain digits",
                    f.name
                )));
            }
        }
        out.insert(f.name.clone(), ExtractedFieldClaim { value, quote });
    }
    Ok(out)
}

fn clip_extract_text_4000(text: &str) -> String {
    let chars: Vec<char> = text.chars().collect();
    if chars.len() <= 4000 {
        return text.to_owned();
    }
    let head: String = chars[..3000].iter().collect();
    let tail: String = chars[chars.len() - 1000..].iter().collect();
    format!("{head}\n...\n{tail}")
}

#[cfg(test)]
mod prose_report_tests {
    use super::*;

    fn report_value(summary_len: usize) -> Value {
        json!({
            "summary": "x".repeat(summary_len),
            "findings": [{ "claim": "c", "source": "s" }],
            "remaining": []
        })
    }

    #[test]
    fn child_report_accepts_up_to_1500_char_summary() {
        assert!(validate_child_report(&report_value(600)).is_ok());
        assert!(validate_child_report(&report_value(1500)).is_ok());
    }

    #[test]
    fn child_report_rejects_overlong_and_empty_summary() {
        assert!(validate_child_report(&report_value(1501)).is_err());
        let mut empty = report_value(10);
        empty["summary"] = Value::String("   ".to_owned());
        assert!(validate_child_report(&empty).is_err());
    }

    #[test]
    fn prose_budget_allows_thorough_direct_answers() {
        const {
            assert!(PROSE_MAX_TOKENS >= 1500);
            assert!(REPORT_MAX_TOKENS >= 900);
        }
    }
}
