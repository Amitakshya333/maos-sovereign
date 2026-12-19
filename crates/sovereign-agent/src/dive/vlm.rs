//! Live [`DiveVlm`] adapter backed by `sovereign-llm`'s [`GpuCoordinator`]
//! routing to `ModelRole::Vision` (Qwen2.5-VL-7B llama-server).
//!
//! Safety invariants:
//! - Screenshot JPEG bytes are base64-encoded purely in memory (never written to disk).
//! - The system message is passed verbatim (byte-identical across turns).
//! - Dynamic frame data-URL and `#N` element table always go in the USER message.
//! - Mid-run model swaps are tracked via `GpuCoordinator::status().model_resident`.

use crate::dive::engine::{DiveVlm, TurnInput, TurnOutput, VerifyOutput};
use async_trait::async_trait;
use sovereign_dive::{DiveError, DiveResult};
use sovereign_llm::GpuCoordinator;
use sovereign_types::ChatMessage;
use std::sync::Arc;

pub struct SovereignDiveVlm {
    _coordinator: Arc<GpuCoordinator>,
}

impl SovereignDiveVlm {
    pub fn new(coordinator: Arc<GpuCoordinator>) -> Self {
        Self {
            _coordinator: coordinator,
        }
    }
}

pub fn encode_jpeg_data_url(_jpeg: &[u8]) -> String {
    String::new()
}

pub fn build_turn_messages(_input: &TurnInput) -> Vec<ChatMessage> {
    Vec::new()
}

pub fn parse_verify_json(_raw: &str) -> VerifyOutput {
    VerifyOutput {
        complete: false,
        reason: "unimplemented".into(),
    }
}

#[async_trait]
impl DiveVlm for SovereignDiveVlm {
    async fn complete_turn(&self, _input: TurnInput) -> DiveResult<TurnOutput> {
        Err(DiveError::Internal("unimplemented".into()))
    }

    async fn verify_completion(
        &self,
        _system_prompt: &str,
        _user_message: &str,
        _frame_jpeg: &[u8],
    ) -> DiveResult<VerifyOutput> {
        Err(DiveError::Internal("unimplemented".into()))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use sovereign_types::ChatRole;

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

        let fenced = parse_verify_json("```json\n{\"complete\": false, \"reason\": \"still open\"}\n```");
        assert!(!fenced.complete);
        assert_eq!(fenced.reason, "still open");

        let bad = parse_verify_json("I think it looks fine!");
        assert!(!bad.complete);
    }
}
