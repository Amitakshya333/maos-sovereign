use crate::ring::tools::{find_tool, SchemaCtx};
use crate::ring::types::{Effect, RingError, RingResult};
use regex::Regex;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::{BTreeMap, HashSet};
use std::fs;
use std::path::Path;

const FUTURE_CATALOGUE_TOOLS: &[&str] = &[
    "find_duplicates",
    "read_document",
    "archive_files",
    "extract_table",
    "calc_table",
    "extract_fields",
    "table_to_xlsx",
    "ask_agent",
    "notify_user",
    "memory_save",
    "kb_search",
    "verify_calculation",
    "make_xlsx",
    "make_docx",
    "make_pptx",
];

const VALID_FAMILIES: &[&str] = &["files", "email", "extract", "report", "agents", "meta"];
const VALID_SLOT_TYPES: &[&str] = &[
    "string",
    "enum",
    "vpath_dir",
    "vpath_file",
    "contact",
    "contact_list",
    "date",
    "int",
    "bool",
    "string_list",
];
const VALID_PINS: &[&str] = &["source_root", "dest_root", "recipient"];

#[derive(Debug, Clone, Deserialize, Serialize)]
pub struct RecipeMatch {
    pub any: Vec<String>,
    #[serde(default)]
    pub all: Vec<String>,
    #[serde(default)]
    pub none: Vec<String>,
    pub examples: Vec<String>,
    #[serde(default)]
    pub verbs: Vec<String>,
}

#[derive(Debug, Clone, Deserialize, Serialize)]
pub struct SlotDef {
    #[serde(rename = "type")]
    pub slot_type: String,
    #[serde(default)]
    pub required: bool,
    #[serde(default)]
    pub default: Option<Value>,
    #[serde(default)]
    pub description: String,
    #[serde(default)]
    pub pin: Option<String>,
    #[serde(default)]
    pub values: Vec<String>,
}

#[derive(Debug, Clone, Deserialize, Serialize)]
pub struct RecipeStepDef {
    pub id: String,
    pub tool: String,
    pub title: String,
    #[serde(default)]
    pub args: BTreeMap<String, Value>,
    #[serde(default)]
    pub fill: Vec<String>,
    #[serde(default)]
    pub hint: Option<String>,
    #[serde(default)]
    pub context: Vec<String>,
    #[serde(default)]
    pub agent: Option<String>,
    #[serde(default = "default_on_error")]
    pub on_error: String,
    #[serde(default)]
    pub effect: Option<Effect>,
    /// Skip this step as done (not failed) when the named slot is unset/empty.
    #[serde(default)]
    pub only_when_slot: Option<String>,
    /// Skip this step as done when a prior `steps.<id>.<field>` output array/string is empty or unset.
    #[serde(default)]
    pub only_when_nonempty: Option<String>,
}

fn default_on_error() -> String {
    "abort".to_owned()
}

#[derive(Debug, Clone, Default, Deserialize, Serialize)]
pub struct RecipeFinish {
    #[serde(default)]
    pub summary: Option<String>,
    #[serde(default)]
    pub notify: bool,
    #[serde(default)]
    pub learn: Option<String>,
}

#[derive(Debug, Clone, Deserialize)]
struct RawRecipe {
    pub id: String,
    pub title: String,
    pub description: String,
    pub family: String,
    pub priority: u8,
    #[serde(rename = "match")]
    pub matcher: RecipeMatch,
    #[serde(default)]
    pub slots: BTreeMap<String, SlotDef>,
    pub steps: Vec<RecipeStepDef>,
    #[serde(default)]
    pub finish: Option<RecipeFinish>,
}

#[derive(Debug, Clone)]
pub struct Recipe {
    pub id: String,
    pub title: String,
    pub description: String,
    pub family: String,
    pub priority: u8,
    pub matcher: RecipeMatch,
    pub slots: BTreeMap<String, SlotDef>,
    pub steps: Vec<RecipeStepDef>,
    pub finish: Option<RecipeFinish>,
    pub valid: bool,
    pub compiled_any: Vec<Regex>,
    pub compiled_all: Vec<Regex>,
    pub compiled_none: Vec<Regex>,
}

impl Recipe {
    pub fn matches_prompt(&self, prompt: &str) -> bool {
        if !self.valid {
            return false;
        }
        let any_hit = self.compiled_any.iter().any(|r| r.is_match(prompt));
        if !any_hit {
            return false;
        }
        let all_hit = self.compiled_all.iter().all(|r| r.is_match(prompt));
        if !all_hit {
            return false;
        }
        let none_hit = self.compiled_none.iter().any(|r| r.is_match(prompt));
        !none_hit
    }
}

pub fn load_recipes_dir(dir: &Path) -> RingResult<Vec<Recipe>> {
    if !dir.exists() {
        return Err(RingError::invalid_input(format!(
            "recipes_dir '{}' does not exist",
            dir.display()
        )));
    }
    let mut paths: Vec<_> = fs::read_dir(dir)
        .map_err(|e| {
            RingError::io(format!(
                "failed reading recipes_dir '{}': {e}",
                dir.display()
            ))
        })?
        .filter_map(|e| e.ok().map(|de| de.path()))
        .filter(|p| p.extension().and_then(|e| e.to_str()) == Some("toml"))
        .collect();
    paths.sort();

    let mut out = Vec::new();
    let mut seen_ids: HashSet<String> = HashSet::new();

    for path in paths {
        let name = path
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or("recipe.toml");
        let raw = fs::read_to_string(&path)
            .map_err(|e| RingError::io(format!("{name}: failed reading recipe: {e}")))?;
        let recipe = parse_recipe_str(name, &raw)?;
        if !seen_ids.insert(recipe.id.clone()) {
            return Err(RingError::invalid_input(format!(
                "{name}: field 'id': duplicate recipe id '{}'",
                recipe.id
            )));
        }
        out.push(recipe);
    }

    Ok(out)
}

pub fn parse_recipe_str(source_name: &str, raw_toml: &str) -> RingResult<Recipe> {
    let raw: RawRecipe = toml::from_str(raw_toml)
        .map_err(|e| RingError::invalid_input(format!("{source_name}: invalid TOML: {e}")))?;

    if !is_valid_recipe_id(&raw.id) {
        return Err(RingError::invalid_input(format!(
            "{source_name}: field 'id': '{}' must match ^[a-z][a-z0-9_]{{2,31}}$",
            raw.id
        )));
    }
    if raw.title.is_empty() || raw.title.chars().count() > 60 {
        return Err(RingError::invalid_input(format!(
            "{source_name}: field 'title': must be 1..=60 characters"
        )));
    }
    if raw.description.is_empty() || raw.description.chars().count() > 200 {
        return Err(RingError::invalid_input(format!(
            "{source_name}: field 'description': must be 1..=200 characters"
        )));
    }
    if !VALID_FAMILIES.contains(&raw.family.as_str()) {
        return Err(RingError::invalid_input(format!(
            "{source_name}: field 'family': unknown family '{}'",
            raw.family
        )));
    }
    if raw.priority > 100 {
        return Err(RingError::invalid_input(format!(
            "{source_name}: field 'priority': must be 0..=100"
        )));
    }
    if raw.matcher.any.is_empty() {
        return Err(RingError::invalid_input(format!(
            "{source_name}: field 'match.any': must have at least 1 regex"
        )));
    }
    if raw.matcher.examples.len() < 2 {
        return Err(RingError::invalid_input(format!(
            "{source_name}: field 'match.examples': must have at least 2 examples"
        )));
    }

    let compiled_any = compile_regex_list(source_name, "match.any", &raw.matcher.any)?;
    let compiled_all = compile_regex_list(source_name, "match.all", &raw.matcher.all)?;
    let compiled_none = compile_regex_list(source_name, "match.none", &raw.matcher.none)?;

    for (slot_name, slot) in &raw.slots {
        if !VALID_SLOT_TYPES.contains(&slot.slot_type.as_str()) {
            return Err(RingError::invalid_input(format!(
                "{source_name}: field 'slots.{slot_name}.type': invalid type '{}'",
                slot.slot_type
            )));
        }
        if slot.slot_type == "enum" && slot.values.is_empty() {
            return Err(RingError::invalid_input(format!(
                "{source_name}: field 'slots.{slot_name}.values': enum slot requires non-empty values"
            )));
        }
        if let Some(pin) = slot.pin.as_deref() {
            if !VALID_PINS.contains(&pin) {
                return Err(RingError::invalid_input(format!(
                    "{source_name}: field 'slots.{slot_name}.pin': invalid pin '{pin}'"
                )));
            }
        }
    }

    if raw.steps.is_empty() {
        return Err(RingError::invalid_input(format!(
            "{source_name}: field 'steps': must have at least 1 step"
        )));
    }

    let empty_schema_ctx = SchemaCtx::new();
    let mut prior_step_ids: HashSet<String> = HashSet::new();
    let mut valid = true;

    for (idx, step) in raw.steps.iter().enumerate() {
        if step.id.is_empty() {
            return Err(RingError::invalid_input(format!(
                "{source_name}: field 'steps[{idx}].id': must not be empty"
            )));
        }
        if !matches!(step.on_error.as_str(), "abort" | "continue") {
            return Err(RingError::invalid_input(format!(
                "{source_name}: field 'steps[{idx}].on_error': must be 'abort' or 'continue'"
            )));
        }
        if let Some(slot) = step.only_when_slot.as_deref() {
            if !raw.slots.contains_key(slot) {
                return Err(RingError::invalid_input(format!(
                    "{source_name}: field 'steps[{idx}].only_when_slot': unknown slot '{slot}'"
                )));
            }
        }
        if let Some(expr) = step.only_when_nonempty.as_deref() {
            validate_template_expr(
                source_name,
                &format!("steps[{idx}].only_when_nonempty"),
                expr.trim(),
                &raw.slots,
                &prior_step_ids,
            )?;
        }
        if let Some(hint) = step.hint.as_deref() {
            if hint.chars().count() > 300 {
                return Err(RingError::invalid_input(format!(
                    "{source_name}: field 'steps[{idx}].hint': exceeds 300 characters"
                )));
            }
        }

        if let Some(spec) = find_tool(&step.tool) {
            if let Some(declared_effect) = step.effect {
                if declared_effect != spec.effect {
                    return Err(RingError::invalid_input(format!(
                        "{source_name}: field 'steps[{idx}].effect': differs from tool '{}' effect '{:?}'",
                        step.tool, spec.effect
                    )));
                }
            }
            let schema = (spec.schema)(&empty_schema_ctx);
            let props = schema.get("properties").and_then(|v| v.as_object());
            for fill_key in &step.fill {
                if step.args.contains_key(fill_key) {
                    return Err(RingError::invalid_input(format!(
                        "{source_name}: field 'steps[{idx}].fill': '{fill_key}' overlaps args"
                    )));
                }
                let in_schema = props.map(|m| m.contains_key(fill_key)).unwrap_or(false);
                if !in_schema {
                    return Err(RingError::invalid_input(format!(
                        "{source_name}: field 'steps[{idx}].fill': '{fill_key}' is not in tool '{}' schema",
                        step.tool
                    )));
                }
            }
        } else if FUTURE_CATALOGUE_TOOLS.contains(&step.tool.as_str()) {
            tracing::warn!(
                recipe = %raw.id,
                tool = %step.tool,
                "recipe names tool not yet in catalogue; marking valid=false"
            );
            valid = false;
        } else {
            return Err(RingError::invalid_input(format!(
                "{source_name}: field 'steps[{idx}].tool': unknown tool '{}'",
                step.tool
            )));
        }

        validate_templates_in_str(
            source_name,
            &format!("steps[{idx}].title"),
            &step.title,
            &raw.slots,
            &prior_step_ids,
        )?;
        for (arg_k, arg_v) in &step.args {
            validate_templates_in_value(
                source_name,
                &format!("steps[{idx}].args.{arg_k}"),
                arg_v,
                &raw.slots,
                &prior_step_ids,
            )?;
        }

        if !prior_step_ids.insert(step.id.clone()) {
            return Err(RingError::invalid_input(format!(
                "{source_name}: field 'steps[{idx}].id': duplicate step id '{}'",
                step.id
            )));
        }
    }

    if let Some(finish) = &raw.finish {
        if let Some(summary) = finish.summary.as_deref() {
            validate_templates_in_str(
                source_name,
                "finish.summary",
                summary,
                &raw.slots,
                &prior_step_ids,
            )?;
        }
    }

    let recipe = Recipe {
        id: raw.id,
        title: raw.title,
        description: raw.description,
        family: raw.family,
        priority: raw.priority,
        matcher: raw.matcher,
        slots: raw.slots,
        steps: raw.steps,
        finish: raw.finish,
        valid,
        compiled_any,
        compiled_all,
        compiled_none,
    };

    if recipe.valid {
        for (i, ex) in recipe.matcher.examples.iter().enumerate() {
            if !recipe.matches_prompt(ex) {
                return Err(RingError::invalid_input(format!(
                    "{source_name}: field 'match.examples[{i}]': example '{ex}' does not match recipe regexes"
                )));
            }
        }
    }

    Ok(recipe)
}

fn is_valid_recipe_id(id: &str) -> bool {
    let b = id.as_bytes();
    b.len() >= 3
        && b.len() <= 32
        && b[0].is_ascii_lowercase()
        && b[1..]
            .iter()
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || *c == b'_')
}

fn compile_regex_list(
    source_name: &str,
    field: &str,
    patterns: &[String],
) -> RingResult<Vec<Regex>> {
    let mut out = Vec::with_capacity(patterns.len());
    for (i, pat) in patterns.iter().enumerate() {
        let re = Regex::new(&format!("(?i){pat}")).map_err(|e| {
            RingError::invalid_input(format!(
                "{source_name}: field '{field}[{i}]': invalid regex '{pat}': {e}"
            ))
        })?;
        out.push(re);
    }
    Ok(out)
}

fn validate_templates_in_value(
    source_name: &str,
    field: &str,
    val: &Value,
    slots: &BTreeMap<String, SlotDef>,
    prior_steps: &HashSet<String>,
) -> RingResult<()> {
    match val {
        Value::String(s) => validate_templates_in_str(source_name, field, s, slots, prior_steps),
        Value::Array(arr) => {
            for (i, item) in arr.iter().enumerate() {
                validate_templates_in_value(
                    source_name,
                    &format!("{field}[{i}]"),
                    item,
                    slots,
                    prior_steps,
                )?;
            }
            Ok(())
        }
        Value::Object(map) => {
            for (k, v) in map {
                validate_templates_in_value(
                    source_name,
                    &format!("{field}.{k}"),
                    v,
                    slots,
                    prior_steps,
                )?;
            }
            Ok(())
        }
        _ => Ok(()),
    }
}

fn validate_templates_in_str(
    source_name: &str,
    field: &str,
    s: &str,
    slots: &BTreeMap<String, SlotDef>,
    prior_steps: &HashSet<String>,
) -> RingResult<()> {
    let mut rest = s;
    while let Some(start) = rest.find("{{") {
        let after = &rest[start + 2..];
        let Some(end) = after.find("}}") else {
            return Err(RingError::invalid_input(format!(
                "{source_name}: field '{field}': unclosed template '{{{{'"
            )));
        };
        let expr = after[..end].trim();
        validate_template_expr(source_name, field, expr, slots, prior_steps)?;
        rest = &after[end + 2..];
    }
    Ok(())
}

fn validate_template_expr(
    source_name: &str,
    field: &str,
    expr: &str,
    slots: &BTreeMap<String, SlotDef>,
    prior_steps: &HashSet<String>,
) -> RingResult<()> {
    let mut parts = expr.split('.');
    match (parts.next(), parts.next()) {
        (Some("slots"), Some(slot_name)) if parts.next().is_none() => {
            if !slots.contains_key(slot_name) {
                return Err(RingError::invalid_input(format!(
                    "{source_name}: field '{field}': template references unknown slot '{slot_name}'"
                )));
            }
            Ok(())
        }
        (Some("steps"), Some(step_id)) if parts.next().is_some() => {
            if !prior_steps.contains(step_id) {
                return Err(RingError::invalid_input(format!(
                    "{source_name}: field '{field}': template references unknown or later step '{step_id}'"
                )));
            }
            Ok(())
        }
        (Some("run"), Some("user" | "date")) if parts.next().is_none() => Ok(()),
        (Some("facts"), Some(_)) => Ok(()),
        (Some("memory"), Some(_)) if parts.next().is_none() => Ok(()),
        _ => Err(RingError::invalid_input(format!(
            "{source_name}: field '{field}': invalid template expression '{{{{{expr}}}}}'"
        ))),
    }
}

pub struct TemplateCtx<'a> {
    pub slots: &'a BTreeMap<String, Value>,
    pub slot_defs: &'a BTreeMap<String, SlotDef>,
    pub step_outputs: &'a BTreeMap<String, Value>,
    pub facts: &'a BTreeMap<String, String>,
    pub run_user: &'a str,
    pub run_date: &'a str,
}

enum RefLookup {
    Value(Value),
    OptionalUnset,
}

pub fn render_args_map(args: &BTreeMap<String, Value>, ctx: &TemplateCtx<'_>) -> RingResult<Value> {
    let mut map = serde_json::Map::new();
    for (k, v) in args {
        if let Some(rendered) = render_value(v, ctx)? {
            map.insert(k.clone(), rendered);
        }
    }
    Ok(Value::Object(map))
}

pub fn render_value(val: &Value, ctx: &TemplateCtx<'_>) -> RingResult<Option<Value>> {
    match val {
        Value::String(s) => {
            let trimmed = s.trim();
            if trimmed.starts_with("{{")
                && trimmed.ends_with("}}")
                && trimmed[2..trimmed.len() - 2].find("{{").is_none()
                && trimmed[2..trimmed.len() - 2].find("}}").is_none()
            {
                let expr = trimmed[2..trimmed.len() - 2].trim();
                return match lookup_ref(expr, ctx)? {
                    RefLookup::OptionalUnset => Ok(None),
                    RefLookup::Value(v) => Ok(Some(v)),
                };
            }
            Ok(Some(Value::String(render_string(s, ctx)?)))
        }
        Value::Array(arr) => {
            let mut out = Vec::with_capacity(arr.len());
            for item in arr {
                if let Some(v) = render_value(item, ctx)? {
                    out.push(v);
                }
            }
            Ok(Some(Value::Array(out)))
        }
        Value::Object(map) => {
            let mut out = serde_json::Map::new();
            for (k, v) in map {
                if let Some(rv) = render_value(v, ctx)? {
                    out.insert(k.clone(), rv);
                }
            }
            Ok(Some(Value::Object(out)))
        }
        other => Ok(Some(other.clone())),
    }
}

pub fn render_string(s: &str, ctx: &TemplateCtx<'_>) -> RingResult<String> {
    let mut out = String::with_capacity(s.len());
    let mut rest = s;
    while let Some(start) = rest.find("{{") {
        out.push_str(&rest[..start]);
        let after = &rest[start + 2..];
        let Some(end) = after.find("}}") else {
            return Err(RingError::new("template_unresolved", "unclosed template"));
        };
        let expr = after[..end].trim();
        match lookup_ref(expr, ctx)? {
            RefLookup::OptionalUnset => {}
            RefLookup::Value(v) => out.push_str(&value_to_text(&v)),
        }
        rest = &after[end + 2..];
    }
    out.push_str(rest);
    Ok(out)
}

fn lookup_ref(expr: &str, ctx: &TemplateCtx<'_>) -> RingResult<RefLookup> {
    let parts: Vec<&str> = expr.split('.').collect();
    match parts.as_slice() {
        ["slots", name] => match ctx.slots.get(*name) {
            Some(Value::Null) | None => {
                let is_optional = ctx
                    .slot_defs
                    .get(*name)
                    .map(|d| !d.required)
                    .unwrap_or(false);
                if is_optional {
                    Ok(RefLookup::OptionalUnset)
                } else {
                    Err(RingError::new(
                        "template_unresolved",
                        format!("slot '{name}' has no value"),
                    ))
                }
            }
            Some(v) => Ok(RefLookup::Value(v.clone())),
        },
        ["steps", step_id, key_path @ ..] if !key_path.is_empty() => {
            let mut cur = ctx.step_outputs.get(*step_id).ok_or_else(|| {
                RingError::new(
                    "template_unresolved",
                    format!("step '{step_id}' has no recorded output"),
                )
            })?;
            for seg in key_path {
                cur = cur.get(*seg).ok_or_else(|| {
                    RingError::new(
                        "template_unresolved",
                        format!("step '{step_id}' output missing key '{seg}'"),
                    )
                })?;
            }
            Ok(RefLookup::Value(cur.clone()))
        }
        ["run", "user"] => Ok(RefLookup::Value(Value::String(ctx.run_user.to_owned()))),
        ["run", "date"] => Ok(RefLookup::Value(Value::String(ctx.run_date.to_owned()))),
        ["facts", rest @ ..] if !rest.is_empty() => {
            // Table fact keys embed dots (e.g. `t1.sum.total`); rejoin them.
            let name = rest.join(".");
            let v = ctx.facts.get(&name).ok_or_else(|| {
                RingError::new("template_unresolved", format!("fact '{name}' not found"))
            })?;
            Ok(RefLookup::Value(Value::String(v.clone())))
        }
        _ => Err(RingError::new(
            "template_unresolved",
            format!("cannot resolve template '{{{{{expr}}}}}'"),
        )),
    }
}

fn value_to_text(v: &Value) -> String {
    match v {
        Value::Null => String::new(),
        Value::String(s) => s.clone(),
        Value::Bool(b) => b.to_string(),
        Value::Number(n) => n.to_string(),
        other => other.to_string(),
    }
}
