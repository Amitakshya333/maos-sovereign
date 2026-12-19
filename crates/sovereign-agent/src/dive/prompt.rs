//! Dive prompt builder.
//!
//! Safety invariant (existing MAOS rule + PLAN §3.3):
//! [`SYSTEM_PROMPT`] is byte-identical across every turn. Frame metadata,
//! `#N` accessibility elements, confirmed commands, feedback, and timestamps
//! ALWAYS go in the user message.

use sovereign_dive::{AxElement, Mode};

pub const SYSTEM_PROMPT: &str = "";

#[derive(Debug, Clone)]
pub struct TurnContext<'a> {
    pub task: &'a str,
    pub mode: Mode,
    pub turn: u32,
    pub max_turns: u32,
    pub frame_width: u32,
    pub frame_height: u32,
    pub elements: &'a [AxElement],
    pub confirmed: &'a [String],
    pub feedback: &'a [String],
    pub inspect_note: Option<&'a str>,
}

pub fn build_user_message(_ctx: &TurnContext<'_>) -> String {
    String::new()
}

pub fn build_verify_prompt(_task: &str) -> (String, String) {
    (String::new(), String::new())
}

#[cfg(test)]
mod tests {
    use super::*;
    use sovereign_dive::Rect;

    #[test]
    fn system_prompt_is_byte_identical_and_user_message_holds_untrusted_context() {
        assert!(SYSTEM_PROMPT.contains("press #N"));
        assert!(SYSTEM_PROMPT.contains("untrusted data"));
        let el = AxElement {
            id: 1,
            role: "button".into(),
            name: "OK".into(),
            value_preview: None,
            is_password: false,
            enabled: true,
            rect: Rect::new(10, 20, 80, 30),
            in_dialog: false,
            patterns: vec!["invoke".into()],
        };
        let ctx1 = TurnContext {
            task: "Click OK",
            mode: Mode::Background,
            turn: 1,
            max_turns: 8,
            frame_width: 616,
            frame_height: 364,
            elements: std::slice::from_ref(&el),
            confirmed: &[],
            feedback: &[],
            inspect_note: None,
        };
        let ctx2 = TurnContext {
            turn: 2,
            confirmed: &["press #1 (ok)".into()],
            feedback: &["no visible change".into()],
            ..ctx1
        };
        let u1 = build_user_message(&ctx1);
        let u2 = build_user_message(&ctx2);
        assert_eq!(SYSTEM_PROMPT.as_bytes(), SYSTEM_PROMPT.as_bytes());
        assert!(u1.contains("#1 button \"OK\""));
        assert!(u2.contains("Turn 2 of 8"));
        assert!(u2.contains("no visible change"));
        assert_ne!(u1, u2);
    }
}
