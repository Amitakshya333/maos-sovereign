use futures_util::StreamExt;
use reqwest::Client;
use serde::{Deserialize, Serialize};
use sovereign_types::{ChatMessage, ChatRole, Result, SovereignError, ToolCall};
use std::collections::{BTreeMap, HashSet};
use std::time::Duration;
use tokio::sync::mpsc;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ToolDefinition {
    #[serde(rename = "type")]
    pub kind: String,
    pub function: ToolFunctionDef,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ToolFunctionDef {
    pub name: String,
    pub description: String,
    pub parameters: serde_json::Value,
}

impl ToolDefinition {
    pub fn function(
        name: impl Into<String>,
        description: impl Into<String>,
        parameters: serde_json::Value,
    ) -> Self {
        Self {
            kind: "function".to_owned(),
            function: ToolFunctionDef {
                name: name.into(),
                description: description.into(),
                parameters,
            },
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct JsonSchemaResponseFormat {
    pub name: String,
    #[serde(default = "default_true")]
    pub strict: bool,
    pub schema: serde_json::Value,
}

fn default_true() -> bool {
    true
}

#[derive(Debug, Clone, Default)]
pub struct CompletionOptions {
    pub max_tokens: Option<u32>,
    pub temperature: Option<f32>,
    pub tools: Vec<ToolDefinition>,
    pub json_schema: Option<JsonSchemaResponseFormat>,
    pub timeout_ms: Option<u64>,
    pub enable_thinking: Option<bool>,
    pub caller: Option<String>,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct TokenUsage {
    #[serde(default)]
    pub prompt_tokens: u32,
    #[serde(default)]
    pub completion_tokens: u32,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct CompletionResponse {
    pub content: String,
    pub tool_calls: Vec<ToolCall>,
    pub model: String,
    pub finish_reason: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub usage: Option<TokenUsage>,
}

#[derive(Debug, Clone, PartialEq)]
pub enum StreamChunk {
    Thinking(String),
    Token(String),
    Done(CompletionResponse),
}

#[derive(Debug, Default)]
struct ToolCallSlot {
    id: String,
    name: String,
    arguments_raw: String,
}

/// Incremental SSE assembler collecting `delta.content` and indexed `delta.tool_calls`
/// across arbitrary chunk boundaries before parsing JSON arguments.
#[derive(Debug, Default)]
pub struct OpenAiSseAssembler {
    content: String,
    slots: BTreeMap<usize, ToolCallSlot>,
    model: Option<String>,
    finish_reason: Option<String>,
    usage: Option<TokenUsage>,
    saw_chunk: bool,
}

impl OpenAiSseAssembler {
    pub fn push_payload(&mut self, json_str: &str) -> Result<Option<String>> {
        let (tok, _) = self.push_payload_with_thinking(json_str)?;
        Ok(tok)
    }

    /// Parse one SSE `data:` payload returning `(content_delta, thinking_delta)`.
    pub fn push_payload_with_thinking(
        &mut self,
        json_str: &str,
    ) -> Result<(Option<String>, Option<String>)> {
        let trimmed = json_str.trim();
        if trimmed.is_empty() || trimmed == "[DONE]" {
            return Ok((None, None));
        }

        let chunk: RawStreamChunk = serde_json::from_str(trimmed)
            .map_err(|e| SovereignError::Internal(format!("invalid OpenAI SSE chunk JSON: {e}")))?;
        self.saw_chunk = true;
        if let Some(m) = chunk.model.filter(|s| !s.trim().is_empty()) {
            self.model = Some(m);
        }
        if let Some(u) = chunk.usage {
            self.usage = Some(TokenUsage {
                prompt_tokens: u.prompt_tokens,
                completion_tokens: u.completion_tokens,
            });
        }

        let mut emitted_content = None;
        let mut emitted_thinking = None;
        if let Some(choice) = chunk.choices.into_iter().next() {
            if let Some(fr) = choice.finish_reason {
                self.finish_reason = Some(fr);
            }
            if let Some(delta) = choice.delta {
                let think_chunk = delta.reasoning_content.or(delta.reasoning);
                if let Some(t) = think_chunk.filter(|s| !s.is_empty()) {
                    emitted_thinking = Some(t);
                }
                if let Some(text) = delta.content {
                    if !text.is_empty() {
                        self.content.push_str(&text);
                        emitted_content = Some(text);
                    }
                }
                for tc in delta.tool_calls {
                    let slot = self.slots.entry(tc.index.unwrap_or(0)).or_default();
                    if let Some(id) = tc.id.filter(|s| !s.is_empty()) {
                        if slot.id.is_empty() {
                            slot.id = id;
                        }
                    }
                    if let Some(func) = tc.function {
                        if let Some(name) = func.name.filter(|s| !s.is_empty()) {
                            if slot.name.is_empty() {
                                slot.name = name;
                            } else if slot.name != name {
                                slot.name.push_str(&name);
                            }
                        }
                        if let Some(args) = func.arguments {
                            slot.arguments_raw.push_str(&args);
                        }
                    }
                }
            }
        }

        Ok((emitted_content, emitted_thinking))
    }

    pub fn saw_chunk(&self) -> bool {
        self.saw_chunk
    }

    pub fn finish(self, default_model: &str) -> Result<CompletionResponse> {
        let mut tool_calls = Vec::new();
        for (idx, slot) in self.slots {
            if slot.id.is_empty() && slot.name.is_empty() && slot.arguments_raw.is_empty() {
                continue;
            }
            if slot.name.trim().is_empty() {
                return Err(SovereignError::Internal(format!(
                    "streamed tool call at index {idx} omitted function name"
                )));
            }
            let raw_args = if slot.arguments_raw.trim().is_empty() {
                "{}"
            } else {
                slot.arguments_raw.trim()
            };
            let parsed_args: serde_json::Value = serde_json::from_str(raw_args).map_err(|e| {
                SovereignError::Internal(format!(
                    "invalid JSON arguments for tool '{}': {e}",
                    slot.name
                ))
            })?;
            tool_calls.push(ToolCall {
                id: if slot.id.is_empty() {
                    format!("tc_{idx}_{}", uuid::Uuid::new_v4().simple())
                } else {
                    slot.id
                },
                name: slot.name,
                arguments: parsed_args,
            });
        }

        Ok(CompletionResponse {
            content: self.content,
            tool_calls,
            model: self.model.unwrap_or_else(|| default_model.to_owned()),
            finish_reason: self.finish_reason,
            usage: self.usage,
        })
    }
}

/// OpenAI-compatible HTTP/SSE client targeting local `llama-server` `/v1/chat/completions`.
#[derive(Debug, Clone)]
pub struct OpenAiCompatClient {
    http: Client,
    cache_prompt: bool,
}

impl Default for OpenAiCompatClient {
    fn default() -> Self {
        Self::new()
    }
}

impl OpenAiCompatClient {
    pub fn new() -> Self {
        let http = Client::builder()
            .no_proxy()
            .build()
            .unwrap_or_else(|_| Client::new());
        Self {
            http,
            cache_prompt: true,
        }
    }

    pub fn with_cache_prompt(mut self, cache_prompt: bool) -> Self {
        self.cache_prompt = cache_prompt;
        self
    }

    pub fn build_request_body(
        model: &str,
        messages: &[ChatMessage],
        opts: &CompletionOptions,
        stream: bool,
    ) -> serde_json::Value {
        Self::build_request_body_with_cache(model, messages, opts, stream, true)
    }

    pub fn build_request_body_with_cache(
        model: &str,
        messages: &[ChatMessage],
        opts: &CompletionOptions,
        stream: bool,
        cache_prompt: bool,
    ) -> serde_json::Value {
        let encoded_messages: Vec<serde_json::Value> =
            messages.iter().map(encode_message).collect();
        let mut body = serde_json::json!({
            "model": model,
            "messages": encoded_messages,
            "stream": stream,
        });
        if stream {
            body["stream_options"] = serde_json::json!({ "include_usage": true });
        }
        if cache_prompt {
            body["cache_prompt"] = serde_json::json!(true);
        }
        if let Some(max_tokens) = opts.max_tokens {
            body["max_tokens"] = serde_json::json!(max_tokens);
        }
        if let Some(temp) = opts.temperature {
            body["temperature"] = serde_json::json!(temp);
        }
        if !opts.tools.is_empty() {
            body["tools"] = serde_json::json!(opts.tools);
        }
        if let Some(enable_thinking) = opts.enable_thinking {
            body["chat_template_kwargs"] = serde_json::json!({
                "enable_thinking": enable_thinking
            });
        }
        if let Some(schema) = &opts.json_schema {
            body["response_format"] = serde_json::json!({
                "type": "json_schema",
                "json_schema": {
                    "name": schema.name,
                    "strict": schema.strict,
                    "schema": schema.schema,
                }
            });
        }
        body
    }

    pub async fn complete(
        &self,
        base_url: &str,
        model: &str,
        messages: &[ChatMessage],
        opts: &CompletionOptions,
    ) -> Result<CompletionResponse> {
        let url = format!("{}/v1/chat/completions", base_url.trim_end_matches('/'));
        let timeout = Duration::from_millis(opts.timeout_ms.unwrap_or(120_000));
        let body =
            Self::build_request_body_with_cache(model, messages, opts, false, self.cache_prompt);

        let resp = self
            .http
            .post(url)
            .timeout(timeout)
            .json(&body)
            .send()
            .await
            .map_err(map_reqwest_err)?;

        let status = resp.status();
        let bytes = resp.bytes().await.map_err(map_reqwest_err)?;
        if !status.is_success() {
            let text = String::from_utf8_lossy(&bytes);
            return Err(SovereignError::Internal(format!(
                "llama-server returned HTTP {status}: {}",
                text.chars().take(400).collect::<String>()
            )));
        }
        let mut parsed = parse_non_stream_completion(&bytes, model)?;
        extract_fallback_tool_calls(&mut parsed, &opts.tools)?;
        Ok(parsed)
    }

    pub async fn stream_complete(
        &self,
        base_url: &str,
        model: &str,
        messages: &[ChatMessage],
        opts: &CompletionOptions,
        tx: Option<mpsc::UnboundedSender<StreamChunk>>,
    ) -> Result<CompletionResponse> {
        let url = format!("{}/v1/chat/completions", base_url.trim_end_matches('/'));
        let timeout = Duration::from_millis(opts.timeout_ms.unwrap_or(120_000));
        let body =
            Self::build_request_body_with_cache(model, messages, opts, true, self.cache_prompt);

        let resp = self
            .http
            .post(url)
            .timeout(timeout)
            .json(&body)
            .send()
            .await
            .map_err(map_reqwest_err)?;

        let status = resp.status();
        let is_json_fallback = resp
            .headers()
            .get(reqwest::header::CONTENT_TYPE)
            .and_then(|v| v.to_str().ok())
            .is_some_and(|ct| ct.to_ascii_lowercase().contains("application/json"));

        if !status.is_success() {
            let bytes = resp.bytes().await.map_err(map_reqwest_err)?;
            let text = String::from_utf8_lossy(&bytes);
            return Err(SovereignError::Internal(format!(
                "llama-server returned HTTP {status}: {}",
                text.chars().take(400).collect::<String>()
            )));
        }

        if is_json_fallback {
            let bytes = resp.bytes().await.map_err(map_reqwest_err)?;
            let mut parsed = parse_non_stream_completion(&bytes, model)?;
            extract_fallback_tool_calls(&mut parsed, &opts.tools)?;
            if let Some(ref sender) = tx {
                if !parsed.content.is_empty() {
                    let _ = sender.send(StreamChunk::Token(parsed.content.clone()));
                }
                let _ = sender.send(StreamChunk::Done(parsed.clone()));
            }
            return Ok(parsed);
        }

        let mut byte_stream = resp.bytes_stream();
        let mut line_buf: Vec<u8> = Vec::new();
        let mut assembler = OpenAiSseAssembler::default();
        let mut token_filter = tx
            .as_ref()
            .filter(|_| !opts.tools.is_empty())
            .map(|sender| StreamTokenFilter::new(sender, &opts.tools));
        let mut saw_done = false;

        while let Some(next_chunk) = byte_stream.next().await {
            let bytes = next_chunk.map_err(map_reqwest_err)?;
            line_buf.extend_from_slice(&bytes);
            while let Some(pos) = line_buf.iter().position(|&b| b == b'\n') {
                let raw_line = String::from_utf8_lossy(&line_buf[..pos])
                    .trim_end_matches('\r')
                    .to_owned();
                line_buf.drain(..=pos);
                if process_sse_line(&raw_line, &mut assembler, tx.as_ref(), token_filter.as_mut())? {
                    saw_done = true;
                    break;
                }
            }
            if saw_done {
                break;
            }
        }

        if !saw_done && !line_buf.is_empty() {
            let tail_decoded = String::from_utf8_lossy(&line_buf);
            let tail = tail_decoded.trim();
            if !tail.is_empty() {
                let _ =
                    process_sse_line(tail, &mut assembler, tx.as_ref(), token_filter.as_mut())?;
            }
        }

        if let Some(filter) = token_filter {
            filter.finish();
        }

        if !assembler.saw_chunk() {
            return Err(SovereignError::Internal(
                "SSE completion stream closed without producing any chunks".into(),
            ));
        }

        let mut final_resp = assembler.finish(model)?;
        extract_fallback_tool_calls(&mut final_resp, &opts.tools)?;
        if let Some(ref sender) = tx {
            let _ = sender.send(StreamChunk::Done(final_resp.clone()));
        }
        Ok(final_resp)
    }
}

fn process_sse_line(
    line: &str,
    assembler: &mut OpenAiSseAssembler,
    tx: Option<&mpsc::UnboundedSender<StreamChunk>>,
    token_filter: Option<&mut StreamTokenFilter<'_>>,
) -> Result<bool> {
    let trimmed = line.trim();
    if trimmed.is_empty() || trimmed.starts_with(':') {
        return Ok(false);
    }
    let Some(data) = trimmed.strip_prefix("data:") else {
        return Ok(false);
    };
    let payload = data.trim();
    if payload == "[DONE]" {
        return Ok(true);
    }
    let (delta_opt, thinking_opt) = assembler.push_payload_with_thinking(payload)?;
    if let Some(sender) = tx {
        if let Some(thinking) = thinking_opt {
            let _ = sender.send(StreamChunk::Thinking(thinking));
        }
        if let Some(delta) = delta_opt {
            if let Some(filter) = token_filter {
                filter.push(&delta);
            } else {
                let _ = sender.send(StreamChunk::Token(delta));
            }
        }
    }
    Ok(false)
}

/// Stateful streaming filter that holds back inline fallback tool JSON (`<tool_call>`,
/// ```` ```json ```` tool fences, and bare `{"name":...}` blocks) before emitting
/// `StreamChunk::Token` deltas, so raw tool JSON never leaks into chat/code UIs.
struct StreamTokenFilter<'a> {
    sender: &'a mpsc::UnboundedSender<StreamChunk>,
    allowed: HashSet<&'a str>,
    buf: String,
    in_other_fence: bool,
}

impl<'a> StreamTokenFilter<'a> {
    fn new(sender: &'a mpsc::UnboundedSender<StreamChunk>, tools: &'a [ToolDefinition]) -> Self {
        Self {
            sender,
            allowed: tools.iter().map(|t| t.function.name.as_str()).collect(),
            buf: String::new(),
            in_other_fence: false,
        }
    }

    fn emit(&self, text: &str) {
        if !text.is_empty() {
            let _ = self.sender.send(StreamChunk::Token(text.to_owned()));
        }
    }

    fn push(&mut self, delta: &str) {
        self.buf.push_str(delta);
        self.drain(false);
    }

    fn finish(mut self) {
        self.drain(true);
    }

    fn drain(&mut self, eof: bool) {
        loop {
            if self.buf.is_empty() {
                break;
            }

            if self.in_other_fence {
                if let Some(nl_or_close) = self.buf.find("```") {
                    let after_ticks = nl_or_close + 3;
                    let end = if let Some(nl) = self.buf[after_ticks..].find('\n') {
                        after_ticks + nl + 1
                    } else if eof {
                        self.buf.len()
                    } else {
                        self.emit(&self.buf[..nl_or_close]);
                        self.buf.drain(..nl_or_close);
                        break;
                    };
                    self.emit(&self.buf[..end]);
                    self.buf.drain(..end);
                    self.in_other_fence = false;
                    continue;
                }
                if eof || self.buf.len() > 2 {
                    let keep = if eof { 0 } else { 2 };
                    let flush_end = floor_char_boundary(&self.buf, self.buf.len() - keep);
                    if flush_end > 0 {
                        self.emit(&self.buf[..flush_end]);
                        self.buf.drain(..flush_end);
                    }
                }
                break;
            }

            // Find earliest candidate tool trigger: `<tool_call`, ```` ``` ````, or `{` at start/ws.
            let next_tag = self.buf.find('<');
            let next_tick = self.buf.find('`');
            let next_brace = find_candidate_brace(&self.buf);
            let earliest = [next_tag, next_tick, next_brace]
                .into_iter()
                .flatten()
                .min();

            let Some(pos) = earliest else {
                self.emit(&self.buf);
                self.buf.clear();
                break;
            };

            if pos > 0 {
                self.emit(&self.buf[..pos]);
                self.buf.drain(..pos);
            }

            if self.buf.starts_with('<') {
                const TAG: &str = "<tool_call";
                if self.buf.starts_with(TAG) {
                    if let Some(close) = self.buf.find("</tool_call>") {
                        let mut end = close + "</tool_call>".len();
                        while end < self.buf.len()
                            && matches!(self.buf.as_bytes()[end], b' ' | b'\r' | b'\n')
                        {
                            end += 1;
                        }
                        self.buf.drain(..end);
                        continue;
                    }
                    if eof {
                        self.buf.clear();
                    }
                    break;
                }
                if !eof && TAG.starts_with(self.buf.as_str()) {
                    break;
                }
                let advance = self.buf.chars().next().map_or(1, char::len_utf8);
                self.emit(&self.buf[..advance]);
                self.buf.drain(..advance);
                continue;
            }

            if self.buf.starts_with('`') {
                if self.buf.starts_with("```") {
                    let Some(nl_rel) = self.buf[3..].find('\n') else {
                        if eof {
                            if looks_like_truncated_tool_fence(&self.buf, &self.allowed) {
                                self.buf.clear();
                            } else {
                                self.emit(&self.buf);
                                self.buf.clear();
                            }
                        }
                        break;
                    };
                    let lang = self.buf[3..3 + nl_rel].trim().to_ascii_lowercase();
                    if !lang.is_empty() && lang != "json" {
                        let header_end = 3 + nl_rel + 1;
                        self.emit(&self.buf[..header_end]);
                        self.buf.drain(..header_end);
                        self.in_other_fence = true;
                        continue;
                    }
                    let body_start = 3 + nl_rel + 1;
                    if let Some(rel_close) = self.buf[body_start..].find("```") {
                        let body = &self.buf[body_start..body_start + rel_close];
                        let mut end = body_start + rel_close + 3;
                        while end < self.buf.len()
                            && matches!(self.buf.as_bytes()[end], b' ' | b'\r' | b'\n')
                        {
                            end += 1;
                        }
                        if contains_tool_json(body, &self.allowed) {
                            let stripped = strip_tool_json_from_body(body, &self.allowed);
                            let kept = stripped.trim();
                            if !kept.is_empty() && !kept.chars().all(|c| matches!(c, '}' | ',' | '[' | ']' | ' ' | '\t' | '\r' | '\n')) {
                                self.emit(kept);
                            }
                        } else if !lang.is_empty() || !body.trim().is_empty() {
                            self.emit(&self.buf[..end]);
                        }
                        self.buf.drain(..end);
                        continue;
                    }
                    if eof {
                        let body = &self.buf[body_start..];
                        if contains_tool_json(body, &self.allowed)
                            || looks_like_truncated_tool_fence(&self.buf, &self.allowed)
                        {
                            self.buf.clear();
                        } else {
                            self.emit(&self.buf);
                            self.buf.clear();
                        }
                    }
                    break;
                }
                if !eof && "```".starts_with(self.buf.as_str()) {
                    break;
                }
                let advance = self.buf.chars().next().map_or(1, char::len_utf8);
                self.emit(&self.buf[..advance]);
                self.buf.drain(..advance);
                continue;
            }

            if self.buf.starts_with('{') {
                // Quick reject when after optional whitespace there isn't a JSON string key.
                let after_ws = self.buf[1..].trim_start();
                if !after_ws.is_empty() && !after_ws.starts_with('"') && !after_ws.starts_with('{') {
                    self.emit("{");
                    self.buf.drain(..1);
                    continue;
                }
                if let Some(obj_end) = find_complete_brace_object(&self.buf) {
                    let obj_str = &self.buf[..obj_end];
                    if is_tool_json_object(obj_str, &self.allowed) {
                        let mut end = obj_end;
                        while end < self.buf.len()
                            && matches!(self.buf.as_bytes()[end], b'}' | b' ' | b'\r' | b'\n')
                        {
                            end += 1;
                        }
                        self.buf.drain(..end);
                    } else {
                        self.emit(obj_str);
                        self.buf.drain(..obj_end);
                    }
                    continue;
                }
                if eof {
                    if looks_like_truncated_tool_object(&self.buf, &self.allowed) {
                        self.buf.clear();
                    } else {
                        self.emit(&self.buf);
                        self.buf.clear();
                    }
                }
                break;
            }
        }
    }
}

fn floor_char_boundary(s: &str, mut idx: usize) -> usize {
    idx = idx.min(s.len());
    while idx > 0 && !s.is_char_boundary(idx) {
        idx -= 1;
    }
    idx
}

fn find_candidate_brace(s: &str) -> Option<usize> {
    for (idx, ch) in s.char_indices() {
        if ch == '{' {
            let prev_ok = idx == 0
                || s[..idx]
                    .chars()
                    .next_back()
                    .is_some_and(|c| c.is_whitespace());
            if prev_ok {
                return Some(idx);
            }
        }
    }
    None
}

fn find_complete_brace_object(input: &str) -> Option<usize> {
    let mut depth = 0usize;
    let mut in_string = false;
    let mut escaped = false;
    for (idx, ch) in input.char_indices() {
        if in_string {
            if escaped {
                escaped = false;
            } else if ch == '\\' {
                escaped = true;
            } else if ch == '"' {
                in_string = false;
            }
            continue;
        }
        match ch {
            '"' if depth > 0 => in_string = true,
            '{' => depth += 1,
            '}' if depth > 0 => {
                depth -= 1;
                if depth == 0 {
                    return Some(idx + ch.len_utf8());
                }
            }
            _ => {}
        }
    }
    None
}

fn parse_tool_obj(slice: &str) -> Option<serde_json::Map<String, serde_json::Value>> {
    let parsed = serde_json::from_str::<serde_json::Value>(slice)
        .ok()
        .or_else(|| {
            let inner = slice.strip_prefix('{')?.strip_suffix('}')?.trim();
            if inner.starts_with('{') && inner.ends_with('}') {
                serde_json::from_str::<serde_json::Value>(inner).ok()
            } else {
                None
            }
        });
    match parsed {
        Some(serde_json::Value::Object(map)) => Some(map),
        _ => None,
    }
}

fn is_tool_json_object(slice: &str, allowed: &HashSet<&str>) -> bool {
    let Some(obj) = parse_tool_obj(slice) else {
        return known_tool_name_hint(slice, allowed).is_some();
    };
    if obj
        .get("name")
        .and_then(|v| v.as_str())
        .is_some_and(|name| allowed.contains(name))
    {
        return true;
    }
    infer_bare_deliverable_tool(&obj, allowed).is_some()
}

fn contains_tool_json(body: &str, allowed: &HashSet<&str>) -> bool {
    top_level_brace_spans(body)
        .into_iter()
        .any(|(s, e)| is_tool_json_object(&body[s..e], allowed))
}

fn strip_tool_json_from_body(body: &str, allowed: &HashSet<&str>) -> String {
    let spans: Vec<(usize, usize)> = top_level_brace_spans(body)
        .into_iter()
        .filter(|&(s, e)| is_tool_json_object(&body[s..e], allowed))
        .collect();
    if spans.is_empty() {
        return body.to_owned();
    }
    let mut out = String::new();
    let mut cursor = 0usize;
    for (s, e) in spans {
        if cursor < s {
            out.push_str(&body[cursor..s]);
        }
        cursor = e;
    }
    if cursor < body.len() {
        out.push_str(&body[cursor..]);
    }
    out
}

fn looks_like_truncated_tool_object(s: &str, allowed: &HashSet<&str>) -> bool {
    known_tool_name_hint(s, allowed).is_some()
}

fn known_tool_name_hint<'a>(s: &str, allowed: &HashSet<&'a str>) -> Option<&'a str> {
    let compact: String = s.chars().filter(|c| !c.is_whitespace()).collect();
    allowed
        .iter()
        .copied()
        .find(|name| compact.contains(&format!("\"name\":\"{name}\"")))
}

fn malformed_fallback_tool_name<'a>(source: &str, allowed: &HashSet<&'a str>) -> Option<&'a str> {
    let mut offset = 0;
    while let Some(rel_start) = source[offset..].find('{') {
        let start = offset + rel_start;
        let tail = &source[start..];
        let Some(end) = find_complete_brace_object(tail) else {
            if let Some(name) = known_tool_name_hint(tail, allowed) {
                return Some(name);
            }
            offset = start + 1;
            continue;
        };
        let candidate = &tail[..end];
        if parse_tool_obj(candidate).is_none() {
            if let Some(name) = known_tool_name_hint(candidate, allowed) {
                return Some(name);
            }
        }
        offset = start + end;
    }
    None
}

fn looks_like_truncated_tool_fence(s: &str, allowed: &HashSet<&str>) -> bool {
    s.trim_start().starts_with("```json") && looks_like_truncated_tool_object(s, allowed)
}

pub fn parse_non_stream_completion(
    bytes: &[u8],
    default_model: &str,
) -> Result<CompletionResponse> {
    let raw: RawCompletionResponse = serde_json::from_slice(bytes)
        .map_err(|e| SovereignError::Internal(format!("invalid completion JSON response: {e}")))?;
    let model = raw
        .model
        .filter(|s| !s.trim().is_empty())
        .unwrap_or_else(|| default_model.to_owned());

    let Some(choice) = raw.choices.into_iter().next() else {
        return Err(SovereignError::Internal(
            "completion response contained no choices".into(),
        ));
    };

    let mut tool_calls = Vec::new();
    for (idx, tc) in choice.message.tool_calls.into_iter().enumerate() {
        let name = tc.function.name;
        if name.trim().is_empty() {
            return Err(SovereignError::Internal(format!(
                "tool call {idx} had empty function name"
            )));
        }
        let raw_args = if tc.function.arguments.trim().is_empty() {
            "{}"
        } else {
            tc.function.arguments.trim()
        };
        let arguments: serde_json::Value = serde_json::from_str(raw_args).map_err(|e| {
            SovereignError::Internal(format!(
                "invalid tool call JSON arguments for '{name}': {e}"
            ))
        })?;
        tool_calls.push(ToolCall {
            id: if tc.id.is_empty() {
                format!("tc_{idx}_{}", uuid::Uuid::new_v4().simple())
            } else {
                tc.id
            },
            name,
            arguments,
        });
    }

    Ok(CompletionResponse {
        content: choice.message.content.unwrap_or_default(),
        tool_calls,
        model,
        finish_reason: choice.finish_reason,
        usage: raw.usage.map(|u| TokenUsage {
            prompt_tokens: u.prompt_tokens,
            completion_tokens: u.completion_tokens,
        }),
    })
}

fn encode_message(msg: &ChatMessage) -> serde_json::Value {
    let role = match msg.role {
        ChatRole::System => "system",
        ChatRole::User => "user",
        ChatRole::Assistant => "assistant",
        ChatRole::Tool => "tool",
    };

    if msg.images.is_empty() {
        let mut obj = serde_json::json!({
            "role": role,
            "content": msg.content,
        });
        if let Some(ref tc_id) = msg.tool_call_id {
            obj["tool_call_id"] = serde_json::json!(tc_id);
        }
        if !msg.tool_calls.is_empty() {
            obj["tool_calls"] = encode_tool_calls(&msg.tool_calls);
        }
        return obj;
    }

    let mut parts = Vec::with_capacity(1 + msg.images.len());
    if !msg.content.is_empty() {
        parts.push(serde_json::json!({
            "type": "text",
            "text": msg.content,
        }));
    }
    for img_url in &msg.images {
        parts.push(serde_json::json!({
            "type": "image_url",
            "image_url": { "url": img_url },
        }));
    }
    let mut obj = serde_json::json!({
        "role": role,
        "content": parts,
    });
    if let Some(ref tc_id) = msg.tool_call_id {
        obj["tool_call_id"] = serde_json::json!(tc_id);
    }
    if !msg.tool_calls.is_empty() {
        obj["tool_calls"] = encode_tool_calls(&msg.tool_calls);
    }
    obj
}

fn encode_tool_calls(tool_calls: &[ToolCall]) -> serde_json::Value {
    let encoded: Vec<serde_json::Value> = tool_calls
        .iter()
        .map(|tc| {
            let args_json =
                serde_json::to_string(&tc.arguments).unwrap_or_else(|_| "{}".to_owned());
            serde_json::json!({
                "id": tc.id,
                "type": "function",
                "function": {
                    "name": tc.name,
                    "arguments": args_json,
                }
            })
        })
        .collect();
    serde_json::Value::Array(encoded)
}

fn map_reqwest_err(err: reqwest::Error) -> SovereignError {
    if err.is_timeout() {
        SovereignError::Timeout(format!("llama-server request timed out: {err}"))
    } else if err.is_connect() {
        SovereignError::Unavailable(format!("cannot connect to llama-server: {err}"))
    } else {
        SovereignError::Internal(format!("llama-server HTTP error: {err}"))
    }
}

#[derive(Debug, Deserialize)]
struct RawUsage {
    #[serde(default)]
    prompt_tokens: u32,
    #[serde(default)]
    completion_tokens: u32,
}

#[derive(Debug, Deserialize)]
struct RawStreamChunk {
    model: Option<String>,
    #[serde(default)]
    choices: Vec<RawStreamChoice>,
    #[serde(default)]
    usage: Option<RawUsage>,
}

#[derive(Debug, Deserialize)]
struct RawStreamChoice {
    finish_reason: Option<String>,
    delta: Option<RawStreamDelta>,
}

#[derive(Debug, Deserialize)]
struct RawStreamDelta {
    content: Option<String>,
    #[serde(default)]
    reasoning_content: Option<String>,
    #[serde(default)]
    reasoning: Option<String>,
    #[serde(default, deserialize_with = "deserialize_null_vec")]
    tool_calls: Vec<RawStreamToolCall>,
}

fn deserialize_null_vec<'de, D, T>(deserializer: D) -> std::result::Result<Vec<T>, D::Error>
where
    D: serde::Deserializer<'de>,
    T: Deserialize<'de>,
{
    Ok(Option::<Vec<T>>::deserialize(deserializer)?.unwrap_or_default())
}

/// Extract embedded JSON tool calls (`{{"name":...,"arguments":...}}` or `<tool_call>...</tool_call>`)
/// when a local GGUF template emits tool calls in text content instead of OpenAI `delta.tool_calls`.
pub fn extract_fallback_tool_calls(
    resp: &mut CompletionResponse,
    allowed_tools: &[ToolDefinition],
) -> Result<()> {
    if allowed_tools.is_empty() || resp.content.trim().is_empty() {
        return Ok(());
    }

    let allowed: std::collections::HashSet<&str> = allowed_tools
        .iter()
        .map(|t| t.function.name.as_str())
        .collect();

    let src = resp.content.as_str();
    if let Some(name) = malformed_fallback_tool_name(src, &allowed) {
        return Err(SovereignError::Internal(format!(
            "malformed_arguments: invalid JSON arguments for tool '{name}': malformed or truncated embedded JSON"
        )));
    }
    let mut parsed_spans: Vec<(usize, usize, serde_json::Map<String, serde_json::Value>)> =
        Vec::new();

    for (start, end) in top_level_brace_spans(src) {
        let slice = &src[start..end];
        if let Some(obj) = parse_tool_obj(slice) {
            parsed_spans.push((start, end, obj));
        }
    }

    let had_native_calls = !resp.tool_calls.is_empty();
    let mut extracted = Vec::new();
    let mut matched_spans: Vec<(usize, usize)> = Vec::new();

    // Pass 1: Explicit `{ "name": "<tool>", "arguments": ... }` objects.
    for (start, end, obj) in &parsed_spans {
        let Some(name) = obj.get("name").and_then(|v| v.as_str()) else {
            continue;
        };
        if !allowed.contains(name) {
            continue;
        }

        let args = match obj.get("arguments").or_else(|| obj.get("parameters")) {
            Some(serde_json::Value::Object(m)) => serde_json::Value::Object(m.clone()),
            Some(serde_json::Value::String(s)) => {
                match serde_json::from_str::<serde_json::Value>(s) {
                    Ok(serde_json::Value::Object(m)) => serde_json::Value::Object(m),
                    Ok(_) => {
                        return Err(SovereignError::Internal(format!(
                            "malformed_arguments: invalid JSON arguments for tool '{name}': arguments must be an object"
                        )));
                    }
                    Err(e) => {
                        return Err(SovereignError::Internal(format!(
                            "malformed_arguments: invalid JSON arguments for tool '{name}': {e}"
                        )));
                    }
                }
            }
            None => serde_json::Value::Object(serde_json::Map::new()),
            Some(_) => {
                return Err(SovereignError::Internal(format!(
                    "malformed_arguments: invalid JSON arguments for tool '{name}': arguments must be an object"
                )));
            }
        };

        let idx = extracted.len();
        extracted.push(ToolCall {
            id: format!(
                "tc_emb_{idx}_{}",
                &uuid::Uuid::new_v4().simple().to_string()[..8]
            ),
            name: name.to_owned(),
            arguments: args,
        });
        matched_spans.push((*start, *end));
    }

    // Pass 2: Fallback ONLY inside a ```json ... ``` fence for 7B GGUF outputs that emit a bare
    // Office deliverable argument object (`make_docx`/`make_pptx`/`make_xlsx`).
    if extracted.is_empty() && resp.tool_calls.is_empty() {
        let fenced_ranges = json_fence_ranges(src);
        for (start, end, obj) in &parsed_spans {
            if !fenced_ranges
                .iter()
                .any(|(f_start, f_end)| *start >= *f_start && *end <= *f_end)
            {
                continue;
            }
            if let Some((inferred_name, args)) = infer_bare_deliverable_tool(obj, &allowed) {
                let idx = extracted.len();
                extracted.push(ToolCall {
                    id: format!(
                        "tc_emb_{idx}_{}",
                        &uuid::Uuid::new_v4().simple().to_string()[..8]
                    ),
                    name: inferred_name.to_owned(),
                    arguments: args,
                });
                matched_spans.push((*start, *end));
            }
        }
    }

    let mut had_dangling_tool = false;
    if !extracted.is_empty() || src.contains("<tool_call>") || src.contains("```json") {
        let mut keep_spans: Vec<std::ops::Range<usize>> = Vec::new();
        let mut cursor = 0usize;
        for (start, end) in matched_spans {
            if cursor < start {
                keep_spans.push(cursor..start);
            }
            cursor = end;
        }
        if cursor < src.len() {
            keep_spans.push(cursor..src.len());
        }
        let mut rebuilt = String::new();
        for span in keep_spans {
            rebuilt.push_str(&src[span]);
        }
        if let Some(open_tag) = rebuilt.find("<tool_call>") {
            if rebuilt[open_tag..].contains("</tool_call>").not() {
                rebuilt.truncate(open_tag);
                had_dangling_tool = true;
            }
        }
        if let Some(open_fence) = rebuilt.rfind("```json") {
            let tail = &rebuilt[open_fence..];
            if !tail[7..].contains("```") && looks_like_truncated_tool_object(tail, &allowed) {
                rebuilt.truncate(open_fence);
                had_dangling_tool = true;
            }
        }
        if !extracted.is_empty() || had_dangling_tool {
            let cleaned = strip_empty_json_fences(
                &rebuilt
                    .replace("<tool_call>", "")
                    .replace("</tool_call>", ""),
            );
            let trimmed = cleaned.trim();
            resp.content = if trimmed
                .chars()
                .all(|c| matches!(c, '[' | ']' | ',' | '}' | ' ' | '\t' | '\r' | '\n'))
            {
                String::new()
            } else {
                trimmed.to_owned()
            };
        }
        if !had_native_calls && !extracted.is_empty() {
            resp.tool_calls.extend(extracted);
        }
    }
    Ok(())
}

trait BoolNot {
    fn not(self) -> bool;
}
impl BoolNot for bool {
    fn not(self) -> bool {
        !self
    }
}

fn strip_empty_json_fences(input: &str) -> String {
    let mut out = input.to_owned();
    while let Some(start) = out.find("```json") {
        let Some(nl_rel) = out[start..].find('\n') else {
            break;
        };
        let body_start = start + nl_rel + 1;
        let Some(close_rel) = out[body_start..].find("```") else {
            break;
        };
        let body = &out[body_start..body_start + close_rel];
        if body
            .chars()
            .all(|c| matches!(c, '[' | ']' | ',' | ' ' | '\t' | '\r' | '\n'))
        {
            out.replace_range(start..body_start + close_rel + 3, "");
        } else {
            break;
        }
    }
    out
}

fn json_fence_ranges(input: &str) -> Vec<(usize, usize)> {
    let mut ranges = Vec::new();
    let mut cursor = 0usize;
    while let Some(rel_open) = input[cursor..].find("```json") {
        let open_pos = cursor + rel_open + "```json".len();
        let after_nl = if let Some(nl_rel) = input[open_pos..].find('\n') {
            open_pos + nl_rel + 1
        } else {
            break;
        };
        let Some(rel_close) = input[after_nl..].find("```") else {
            break;
        };
        let close_pos = after_nl + rel_close;
        ranges.push((after_nl, close_pos));
        cursor = close_pos + 3;
    }
    ranges
}

fn infer_bare_deliverable_tool(
    obj: &serde_json::Map<String, serde_json::Value>,
    allowed: &std::collections::HashSet<&str>,
) -> Option<(&'static str, serde_json::Value)> {
    if obj.contains_key("name") {
        return None;
    }
    if allowed.contains("make_docx")
        && obj
            .get("sections")
            .is_some_and(|v| v.as_array().is_some_and(|a| !a.is_empty()))
    {
        let has_title = obj
            .get("title")
            .and_then(|v| v.as_str())
            .is_some_and(|s| !s.trim().is_empty());
        let filename_fallback = obj
            .get("filename")
            .and_then(|v| v.as_str())
            .map(str::trim)
            .filter(|s| !s.is_empty());
        if has_title || filename_fallback.is_some() {
            let mut normalized = obj.clone();
            if !has_title {
                if let Some(fname) = filename_fallback {
                    normalized.insert("title".to_owned(), serde_json::json!(fname));
                }
            }
            return Some(("make_docx", serde_json::Value::Object(normalized)));
        }
    }
    if allowed.contains("make_pptx")
        && obj
            .get("deck_title")
            .and_then(|v| v.as_str())
            .is_some_and(|s| !s.trim().is_empty())
        && obj
            .get("slides")
            .is_some_and(|v| v.as_array().is_some_and(|a| !a.is_empty()))
    {
        return Some(("make_pptx", serde_json::Value::Object(obj.clone())));
    }
    if allowed.contains("make_xlsx")
        && obj
            .get("sheet_name")
            .and_then(|v| v.as_str())
            .is_some_and(|s| !s.trim().is_empty())
        && obj.get("headers").is_some_and(|v| v.as_array().is_some())
        && obj.get("rows").is_some_and(|v| v.as_array().is_some())
    {
        return Some(("make_xlsx", serde_json::Value::Object(obj.clone())));
    }
    None
}

fn top_level_brace_spans(input: &str) -> Vec<(usize, usize)> {
    let mut spans = Vec::new();
    let mut depth = 0usize;
    let mut start = None;
    let mut in_string = false;
    let mut escaped = false;

    for (idx, ch) in input.char_indices() {
        if in_string {
            if escaped {
                escaped = false;
            } else if ch == '\\' {
                escaped = true;
            } else if ch == '"' {
                in_string = false;
            }
            continue;
        }

        match ch {
            '"' if depth > 0 => in_string = true,
            '{' => {
                if depth == 0 {
                    start = Some(idx);
                }
                depth += 1;
            }
            '}' if depth > 0 => {
                depth -= 1;
                if depth == 0 {
                    if let Some(s) = start.take() {
                        spans.push((s, idx + ch.len_utf8()));
                    }
                }
            }
            _ => {}
        }
    }
    spans
}

#[derive(Debug, Deserialize)]
struct RawStreamToolCall {
    index: Option<usize>,
    id: Option<String>,
    function: Option<RawStreamToolFunction>,
}

#[derive(Debug, Deserialize)]
struct RawStreamToolFunction {
    name: Option<String>,
    arguments: Option<String>,
}

#[derive(Debug, Deserialize)]
struct RawCompletionResponse {
    model: Option<String>,
    #[serde(default)]
    choices: Vec<RawCompletionChoice>,
    #[serde(default)]
    usage: Option<RawUsage>,
}

#[derive(Debug, Deserialize)]
struct RawCompletionChoice {
    finish_reason: Option<String>,
    message: RawCompletionMessage,
}

#[derive(Debug, Deserialize)]
struct RawCompletionMessage {
    content: Option<String>,
    #[serde(default)]
    tool_calls: Vec<RawCompletionToolCall>,
}

#[derive(Debug, Deserialize)]
struct RawCompletionToolCall {
    #[serde(default)]
    id: String,
    function: RawCompletionToolFunction,
}

#[derive(Debug, Deserialize)]
struct RawCompletionToolFunction {
    #[serde(default)]
    name: String,
    #[serde(default)]
    arguments: String,
}

#[cfg(test)]
mod usage_tests {
    use super::*;

    #[test]
    fn completion_response_parses_usage_non_stream_and_sse() {
        let non_stream = br#"{
            "model": "qwen2.5-7b-instruct",
            "choices": [{"finish_reason": "stop", "message": {"content": "hello", "tool_calls": []}}],
            "usage": {"prompt_tokens": 120, "completion_tokens": 18}
        }"#;
        let parsed = parse_non_stream_completion(non_stream, "fallback").unwrap();
        assert_eq!(
            parsed.usage,
            Some(TokenUsage {
                prompt_tokens: 120,
                completion_tokens: 18
            })
        );

        let mut sse = OpenAiSseAssembler::default();
        assert_eq!(
            sse.push_payload(r#"{"choices":[{"delta":{"content":"hi"}}]}"#)
                .unwrap(),
            Some("hi".to_owned())
        );
        assert_eq!(
            sse.push_payload(
                r#"{"choices":[{"finish_reason":"stop","delta":{}}],"usage":{"prompt_tokens":55,"completion_tokens":9}}"#
            )
            .unwrap(),
            None
        );
        let streamed = sse.finish("fallback").unwrap();
        assert_eq!(
            streamed.usage,
            Some(TokenUsage {
                prompt_tokens: 55,
                completion_tokens: 9
            })
        );
    }

    #[test]
    fn stream_token_filter_suppresses_tool_json_and_preserves_normal_code() {
        let tools = vec![
            ToolDefinition::function("code_search", "search", serde_json::json!({})),
            ToolDefinition::function("code_read", "read", serde_json::json!({})),
        ];
        let (tx, mut rx) = mpsc::unbounded_channel();
        let mut filter = StreamTokenFilter::new(&tx, &tools);

        let chunks = [
            "Inspecting now.\n```j",
            "son\n{\"name\":\"code_search\",\"arguments\":{\"query\":\"main\"}}\n}\n```\n",
            "{\"name\":\"code_read\",\"arguments\":{\"path\":\"a.rs\"}}}\n",
            "```rust\nfn main() { println!(\"ok\"); }\n```\n",
            "<tool_cal",
            "l>{\"name\":\"code_read\",\"arguments\":{\"path\":\"src/main.rs\"}}</tool_call>\nDone.",
        ];
        for c in chunks {
            filter.push(c);
        }
        filter.finish();
        drop(tx);

        let mut combined = String::new();
        while let Ok(StreamChunk::Token(tok)) = rx.try_recv() {
            combined.push_str(&tok);
        }
        assert!(!combined.contains("code_search"), "got: {combined}");
        assert!(!combined.contains("<tool_call>"), "got: {combined}");
        assert!(!combined.contains("code_read"), "got: {combined}");
        assert!(!combined.trim_start().starts_with('}'), "stray brace leaked: {combined}");
        assert!(!combined.contains("```rust") || !combined.contains("}\n```rust"), "stray brace before rust block: {combined}");
        assert!(combined.contains("Inspecting now."), "got: {combined}");
        assert!(combined.contains("fn main() { println!(\"ok\"); }"), "got: {combined}");
        assert!(combined.contains("Done."), "got: {combined}");
    }
}
