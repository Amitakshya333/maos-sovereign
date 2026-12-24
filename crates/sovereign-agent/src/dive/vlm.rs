//! Live [`DiveVlm`] adapter backed by `sovereign-llm`'s [`GpuCoordinator`]
//! routing to `ModelRole::Vision` (Qwen2.5-VL-7B llama-server).
//!
//! Safety invariants:
//! - Screenshot JPEG bytes are base64-encoded purely in memory (never written to disk).
//! - The system message is passed verbatim (byte-identical across turns).
//! - Dynamic frame data-URL and `#N` element table always go in the USER message.
//! - Mid-run model swaps are tracked via `GpuCoordinator::status().model_resident`.

use crate::dive::engine::{DiveVlm, TurnInput, TurnOutput, VerifyOutput};
use crate::dive::prompt::build_verify_prompt_with_uia;
use async_trait::async_trait;
use serde::Deserialize;
use serde_json::json;
use sovereign_dive::{AxElement, DiveError, DiveResult};
use sovereign_llm::{CompletionOptions, GpuCoordinator, JobPriority, JsonSchemaResponseFormat};
use sovereign_types::{ChatMessage, ChatRole, ModelRole};
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{Arc, Mutex};

const DEFAULT_VERIFY_MAX_TOKENS: u32 = 128;

/// Strict JSON schema passed to `llama-server` during final task verification
/// so Qwen2.5-VL-7B never emits unparseable prose around `{"complete", "reason"}`.
pub fn verify_json_schema() -> JsonSchemaResponseFormat {
    JsonSchemaResponseFormat {
        name: "dive_verify_completion".to_owned(),
        strict: true,
        schema: json!({
            "type": "object",
            "properties": {
                "complete": { "type": "boolean" },
                "reason": { "type": "string" }
            },
            "required": ["complete", "reason"],
            "additionalProperties": false
        }),
    }
}

/// Live `DiveVlm` adapter that dispatches vision turns through `GpuCoordinator`.
pub struct SovereignDiveVlm {
    coordinator: Arc<GpuCoordinator>,
    resident_seen: Mutex<Option<String>>,
    swaps: AtomicU32,
}

impl SovereignDiveVlm {
    pub fn new(coordinator: Arc<GpuCoordinator>) -> Self {
        let initial = coordinator.status().model_resident;
        Self {
            coordinator,
            resident_seen: Mutex::new(initial),
            swaps: AtomicU32::new(0),
        }
    }

    /// Number of observed mid-run resident model changes.
    pub fn model_swaps(&self) -> u32 {
        self.swaps.load(Ordering::SeqCst)
    }

    /// Most recently observed resident model id, if any.
    pub fn resident_model(&self) -> Option<String> {
        self.resident_seen.lock().ok().and_then(|g| g.clone())
    }

    /// Track a resident-model observation; increments `model_swaps` only when a
    /// previously seen resident model is replaced by a different model id.
    pub fn record_resident_model(&self, resident: Option<String>) {
        let Some(next) = resident else {
            return;
        };
        if let Ok(mut guard) = self.resident_seen.lock() {
            if let Some(ref prev) = *guard {
                if prev != &next {
                    self.swaps.fetch_add(1, Ordering::SeqCst);
                }
            }
            *guard = Some(next);
        }
    }

    async fn call_vision(
        &self,
        messages: Vec<ChatMessage>,
        max_tokens: u32,
        json_schema: Option<JsonSchemaResponseFormat>,
    ) -> DiveResult<(String, Option<String>)> {
        self.record_resident_model(self.coordinator.status().model_resident);
        let opts = CompletionOptions {
            max_tokens: Some(max_tokens.max(1)),
            temperature: Some(0.0),
            json_schema,
            caller: Some("dive".to_owned()),
            ..CompletionOptions::default()
        };
        let resp = self
            .coordinator
            .complete(ModelRole::Vision, JobPriority::Interactive, messages, opts)
            .await
            .map_err(|e| DiveError::Internal(format!("dive VLM completion failed: {e}")))?;
        self.record_resident_model(self.coordinator.status().model_resident);
        Ok((resp.content, resp.finish_reason))
    }
}

/// Pure in-memory base64 JPEG data-URL encoder (zero temp files on disk).
pub fn encode_jpeg_data_url(jpeg: &[u8]) -> String {
    const TABLE: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    const PREFIX: &str = "data:image/jpeg;base64,";
    let mut out = String::with_capacity(PREFIX.len() + jpeg.len().div_ceil(3) * 4);
    out.push_str(PREFIX);
    for chunk in jpeg.chunks(3) {
        let b0 = chunk[0] as u32;
        let b1 = if chunk.len() > 1 { chunk[1] as u32 } else { 0 };
        let b2 = if chunk.len() > 2 { chunk[2] as u32 } else { 0 };
        let triple = (b0 << 16) | (b1 << 8) | b2;
        out.push(TABLE[((triple >> 18) & 0x3F) as usize] as char);
        out.push(TABLE[((triple >> 12) & 0x3F) as usize] as char);
        out.push(if chunk.len() > 1 {
            TABLE[((triple >> 6) & 0x3F) as usize] as char
        } else {
            '='
        });
        out.push(if chunk.len() > 2 {
            TABLE[(triple & 0x3F) as usize] as char
        } else {
            '='
        });
    }
    out
}

/// Build the 2-message turn payload keeping `system_prompt` byte-identical and
/// attaching the JPEG frame strictly to the USER message.
pub fn build_turn_messages(input: &TurnInput) -> Vec<ChatMessage> {
    build_frame_messages(&input.system_prompt, &input.user_message, &input.frame_jpeg)
}

fn build_frame_messages(
    system_prompt: &str,
    user_message: &str,
    frame_jpeg: &[u8],
) -> Vec<ChatMessage> {
    let data_url = encode_jpeg_data_url(frame_jpeg);
    vec![
        ChatMessage {
            role: ChatRole::System,
            content: system_prompt.to_owned(),
            tool_call_id: None,
            tool_calls: Vec::new(),
            images: Vec::new(),
        },
        ChatMessage {
            role: ChatRole::User,
            content: user_message.to_owned(),
            tool_call_id: None,
            tool_calls: Vec::new(),
            images: vec![data_url],
        },
    ]
}

#[derive(Deserialize)]
struct VerifyWire {
    complete: bool,
    #[serde(default)]
    reason: String,
}

fn strip_markdown_fence(raw: &str) -> &str {
    let trimmed = raw.trim();
    if let Some(rest) = trimmed.strip_prefix("```") {
        let after_lang = rest
            .strip_prefix("json")
            .or_else(|| rest.strip_prefix("JSON"))
            .unwrap_or(rest);
        let body = after_lang.trim_start();
        if let Some(inner) = body.strip_suffix("```") {
            return inner.trim();
        }
    }
    trimmed
}

/// Build the 2-message verification payload including redacted non-password UIA
/// text/state evidence (e.g. `Status: ... clicked`, updated field `value=`)
/// alongside the JPEG frame strictly inside the USER message.
pub fn build_verify_messages_with_uia(
    task: &str,
    elements: &[AxElement],
    frame_jpeg: &[u8],
) -> Vec<ChatMessage> {
    let (system_prompt, user_message) = build_verify_prompt_with_uia(task, elements);
    build_frame_messages(&system_prompt, &user_message, frame_jpeg)
}

fn extract_embedded_fence(raw: &str) -> Option<&str> {
    let start = raw.find("```")?;
    let after_open = &raw[start + 3..];
    let body_start = after_open
        .strip_prefix("json")
        .or_else(|| after_open.strip_prefix("JSON"))
        .unwrap_or(after_open)
        .trim_start();
    let end = body_start.find("```")?;
    Some(body_start[..end].trim())
}

/// Parse the verification JSON reply, accepting plain JSON or a single fenced
/// JSON block (even if preceded by brief framing prose). Fails closed
/// (`complete: false`) on any malformed or non-JSON response.
pub fn parse_verify_json(raw: &str) -> VerifyOutput {
    let candidate = strip_markdown_fence(raw);
    match serde_json::from_str::<VerifyWire>(candidate) {
        Ok(parsed) => VerifyOutput {
            complete: parsed.complete,
            reason: parsed.reason,
        },
        Err(first_err) => {
            if let Some(fenced) = extract_embedded_fence(raw) {
                if let Ok(parsed) = serde_json::from_str::<VerifyWire>(fenced) {
                    return VerifyOutput {
                        complete: parsed.complete,
                        reason: parsed.reason,
                    };
                }
            }
            VerifyOutput {
                complete: false,
                reason: format!("unparseable verification output: {first_err}"),
            }
        }
    }
}

#[async_trait]
impl DiveVlm for SovereignDiveVlm {
    async fn complete_turn(&self, input: TurnInput) -> DiveResult<TurnOutput> {
        let msgs = build_turn_messages(&input);
        let (text, finish_reason) = self.call_vision(msgs, input.max_tokens, None).await?;
        let truncated = finish_reason.as_deref() == Some("length");
        Ok(TurnOutput { text, truncated })
    }

    async fn verify_completion(
        &self,
        system_prompt: &str,
        user_message: &str,
        frame_jpeg: &[u8],
    ) -> DiveResult<VerifyOutput> {
        let msgs = build_frame_messages(system_prompt, user_message, frame_jpeg);
        let (text, _finish_reason) = self
            .call_vision(msgs, DEFAULT_VERIFY_MAX_TOKENS, Some(verify_json_schema()))
            .await?;
        Ok(parse_verify_json(&text))
    }

    fn swap_count(&self) -> u32 {
        self.model_swaps()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn encodes_jpeg_data_url_in_memory_without_disk_io() {
        let bytes = [0xFFu8, 0xD8, 0xFF, 0xD9];
        let url = encode_jpeg_data_url(&bytes);
        assert!(url.starts_with("data:image/jpeg;base64,"));
        assert_eq!(url, "data:image/jpeg;base64,/9j/2Q==");
    }

    #[test]
    fn build_turn_messages_keeps_system_byte_identical_and_puts_frame_in_user() {
        let input = TurnInput {
            system_prompt: "SYS_PROMPT_EXACT".into(),
            user_message: "Task: Click OK\n#1 button \"OK\"".into(),
            frame_jpeg: vec![0xFF, 0xD8, 0xFF, 0xD9],
            max_tokens: 300,
        };
        let msgs = build_turn_messages(&input);
        assert_eq!(msgs.len(), 2);
        assert_eq!(msgs[0].role, ChatRole::System);
        assert_eq!(msgs[0].content, "SYS_PROMPT_EXACT");
        assert!(msgs[0].images.is_empty());
        assert_eq!(msgs[1].role, ChatRole::User);
        assert!(msgs[1].content.contains("#1 button \"OK\""));
        assert_eq!(msgs[1].images.len(), 1);
        assert!(msgs[1].images[0].starts_with("data:image/jpeg;base64,"));
    }

    #[test]
    fn parse_verify_json_handles_plain_fenced_and_fails_closed() {
        let ok = parse_verify_json(r#"{"complete": true, "reason": "OK clicked"}"#);
        assert!(ok.complete);
        assert_eq!(ok.reason, "OK clicked");

        let fenced =
            parse_verify_json("```json\n{\"complete\": false, \"reason\": \"still open\"}\n```");
        assert!(!fenced.complete);
        assert_eq!(fenced.reason, "still open");

        let embedded = parse_verify_json(
            "Checked:\n```json\n{\"complete\": true, \"reason\": \"Status: OK clicked\"}\n```",
        );
        assert!(embedded.complete);
        assert_eq!(embedded.reason, "Status: OK clicked");

        let bad = parse_verify_json("I think it looks fine!");
        assert!(!bad.complete);
    }

    #[test]
    fn build_verify_messages_with_uia_keeps_evidence_in_user_and_redacts_passwords() {
        use sovereign_dive::Rect;
        let status = AxElement {
            id: 1,
            role: "text".into(),
            name: "Status: OK clicked".into(),
            value_preview: None,
            is_password: false,
            enabled: true,
            rect: Rect::new(0, 0, 120, 20),
            in_dialog: false,
            patterns: vec![],
        };
        let notes = AxElement {
            id: 2,
            role: "edit".into(),
            name: "Notes".into(),
            value_preview: Some("hello dive".into()),
            is_password: false,
            enabled: true,
            rect: Rect::new(0, 24, 120, 20),
            in_dialog: false,
            patterns: vec![],
        };
        let pw = AxElement {
            id: 3,
            role: "edit".into(),
            name: "Password".into(),
            value_preview: Some("FIXTURE_SECRET_9999".into()),
            is_password: true,
            enabled: true,
            rect: Rect::new(0, 48, 120, 20),
            in_dialog: false,
            patterns: vec![],
        };
        let msgs = build_verify_messages_with_uia(
            "Click OK",
            &[status, notes, pw],
            &[0xFF, 0xD8, 0xFF, 0xD9],
        );
        assert_eq!(msgs.len(), 2);
        assert_eq!(msgs[0].role, ChatRole::System);
        assert!(msgs[0].images.is_empty());
        assert_eq!(msgs[1].role, ChatRole::User);
        assert!(msgs[1].content.contains("Status: OK clicked"));
        assert!(msgs[1].content.contains("value=\"hello dive\""));
        assert!(!msgs[1].content.contains("FIXTURE_SECRET_9999"));
        assert!(!msgs[1].content.contains("Password"));
        assert_eq!(msgs[1].images.len(), 1);

        let schema = verify_json_schema();
        assert!(schema.strict);
        assert_eq!(schema.schema["required"], json!(["complete", "reason"]));
    }

    #[test]
    fn build_turn_messages_carries_compacted_elements_and_verify_budget_is_capped() {
        use crate::dive::prompt::{build_user_message, TurnContext, SYSTEM_PROMPT};
        use sovereign_dive::{Mode, Rect};

        const { assert!(DEFAULT_VERIFY_MAX_TOKENS <= 128); }

        let mut elements: Vec<AxElement> = (1..=45)
            .map(|i| AxElement {
                id: i,
                role: if i <= 40 { "pane".into() } else { "button".into() },
                name: if i <= 40 { String::new() } else { format!("Key {i}") },
                value_preview: None,
                is_password: false,
                enabled: true,
                rect: Rect::new(0, i as i32 * 10, 40, 20),
                in_dialog: false,
                patterns: vec![],
            })
            .collect();
        elements.push(AxElement {
            id: 46,
            role: "field".into(),
            name: "Password".into(),
            value_preview: Some("TOP_SECRET_123".into()),
            is_password: true,
            enabled: true,
            rect: Rect::new(0, 500, 120, 20),
            in_dialog: false,
            patterns: vec![],
        });

        let ctx = TurnContext {
            task: "Press Key 41",
            target_app: Some("Calculator"),
            mode: Mode::Background,
            turn: 1,
            max_turns: 8,
            frame_width: 320,
            frame_height: 500,
            elements: &elements,
            confirmed: &[],
            feedback: &[],
            inspect_note: None,
            prior_steps: &["Opened Calculator".into()],
        };
        let user_msg = build_user_message(&ctx);
        let msgs = build_turn_messages(&TurnInput {
            system_prompt: SYSTEM_PROMPT.to_owned(),
            user_message: user_msg,
            frame_jpeg: vec![0xFF, 0xD8, 0xFF, 0xD9],
            max_tokens: 300,
        });
        assert_eq!(msgs.len(), 2);
        assert_eq!(msgs[0].content, SYSTEM_PROMPT);
        assert!(msgs[0].images.is_empty());
        assert_eq!(msgs[1].images.len(), 1);
        assert!(msgs[1].content.contains("Recent session steps: Opened Calculator"));
        assert!(!msgs[1].content.contains("#1 pane \"\""));
        assert!(msgs[1].content.contains("#41 button \"Key 41\""));
        assert!(!msgs[1].content.contains("#41 button \"Key 41\" @("));
        assert!(msgs[1].content.contains("#46 field \"Password\" [password]"));
        assert!(!msgs[1].content.contains("TOP_SECRET_123"));
    }
}
