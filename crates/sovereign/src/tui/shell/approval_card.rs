//! Bound approval card state with SHA-256 draft binding for strict email sends.

use crate::cli_output::{sanitize_multiline_text, sanitize_terminal_text};
use serde_json::{json, Value};
use sovereign_safety::hash_data;
use sovereign_types::ApprovalRequest;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum ApprovalTier {
    Safe,
    #[default]
    Confirm,
    Strict,
}

impl ApprovalTier {
    pub fn parse(tier_str: Option<&str>, tool: &str, preview: &Value) -> Self {
        if tool == "email_send"
            || tier_str.is_some_and(|s| s.eq_ignore_ascii_case("strict"))
            || preview.get("kind").and_then(Value::as_str) == Some("email")
        {
            Self::Strict
        } else if tier_str.is_some_and(|s| s.eq_ignore_ascii_case("safe")) {
            Self::Safe
        } else {
            Self::Confirm
        }
    }

    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Safe => "safe",
            Self::Confirm => "confirm",
            Self::Strict => "strict",
        }
    }
}

/// Compute lowercase hex SHA-256 of canonical email fields using
/// `sovereign_safety::hash_data` (canonical sorted-key JSON + SHA-256).
pub fn compute_email_draft_sha256(preview: &Value) -> String {
    let canonical = json!({
        "from": preview.get("from").and_then(Value::as_str).unwrap_or(""),
        "to": normalize_addr_list(preview.get("to")),
        "cc": normalize_addr_list(preview.get("cc")),
        "bcc": normalize_addr_list(preview.get("bcc")),
        "reply_to": preview.get("reply_to").and_then(Value::as_str).unwrap_or(""),
        "subject": preview.get("subject").and_then(Value::as_str).unwrap_or(""),
        "body": preview.get("body").and_then(Value::as_str).unwrap_or(""),
        "attachments": preview
            .get("attachments")
            .cloned()
            .unwrap_or_else(|| Value::Array(Vec::new())),
    });
    hash_data(&canonical)
}

fn effective_email_draft(preview: &Value, container: &Value) -> Value {
    let pick_str = |k: &str| {
        preview
            .get(k)
            .or_else(|| container.get(k))
            .and_then(Value::as_str)
            .unwrap_or("")
    };
    let pick_val = |k: &str| preview.get(k).or_else(|| container.get(k));
    json!({
        "from": pick_str("from"),
        "to": normalize_addr_list(pick_val("to")),
        "cc": normalize_addr_list(pick_val("cc")),
        "bcc": normalize_addr_list(pick_val("bcc")),
        "reply_to": pick_str("reply_to"),
        "subject": pick_str("subject"),
        "body": pick_str("body"),
        "attachments": pick_val("attachments")
            .cloned()
            .unwrap_or_else(|| Value::Array(Vec::new())),
    })
}

fn collect_policy_violations(preview: &Value, container: &Value) -> Vec<String> {
    let mut violations: Vec<String> = Vec::new();
    let push_unique = |out: &mut Vec<String>, raw: &str| {
        let clean = sanitize_terminal_text(raw);
        if !clean.is_empty() && !out.iter().any(|v| v == &clean) {
            out.push(clean);
        }
    };
    // Match real backend schema (`mail.rs`: `preview.policy = { ok, violations }`)
    // as well as flat `policy_violations` arrays.
    for candidate in [
        preview.pointer("/policy/violations"),
        container.pointer("/policy/violations"),
        container.get("policy_violations"),
        preview.get("policy_violations"),
    ] {
        if let Some(arr) = candidate.and_then(Value::as_array) {
            for item in arr {
                if let Some(s) = item.as_str() {
                    push_unique(&mut violations, s);
                }
            }
        }
    }
    let policy_failed = preview.pointer("/policy/ok").and_then(Value::as_bool) == Some(false)
        || container.pointer("/policy/ok").and_then(Value::as_bool) == Some(false);
    if policy_failed && violations.is_empty() {
        violations.push("email policy check failed".to_owned());
    }
    violations
}

fn normalize_addr_list(val: Option<&Value>) -> Vec<String> {
    match val {
        Some(Value::String(s)) if !s.trim().is_empty() => vec![s.trim().to_owned()],
        Some(Value::Array(arr)) => arr
            .iter()
            .filter_map(Value::as_str)
            .map(|s| s.trim().to_owned())
            .collect(),
        _ => Vec::new(),
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct BoundApprovalCard {
    pub approval_id: String,
    pub tool: String,
    pub tier: ApprovalTier,
    pub risk: String,
    pub summary: String,
    pub preview: Value,
    pub draft_sha256: Option<String>,
    pub policy_violations: Vec<String>,
    pub is_email_send: bool,
    pub from_addr: Option<String>,
    pub to_addrs: Vec<String>,
    pub subject: Option<String>,
    pub body_preview: Option<String>,
    pub confirm_deadline_secs: Option<u64>,
    pub visible: bool,
}

impl BoundApprovalCard {
    pub fn from_request(req: &ApprovalRequest) -> Self {
        let preview = req
            .args
            .get("preview")
            .cloned()
            .unwrap_or_else(|| req.args.clone());
        let tier_str = req.args.get("tier").and_then(Value::as_str);
        build_card(
            req.id.clone(),
            req.tool.clone(),
            req.risk.clone(),
            tier_str,
            &req.args,
            preview,
        )
    }

    pub fn from_ring_event(data: &Value) -> Option<Self> {
        let approval_id = data
            .get("approval_id")
            .or_else(|| data.get("id"))
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())?
            .to_owned();
        let tool = data
            .get("tool")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_owned();
        let risk = data
            .get("risk")
            .and_then(Value::as_str)
            .unwrap_or("unknown")
            .to_owned();
        let tier_str = data.get("tier").and_then(Value::as_str);
        let preview = data
            .get("preview")
            .cloned()
            .unwrap_or_else(|| data.clone());
        Some(build_card(approval_id, tool, risk, tier_str, data, preview))
    }

    pub fn short_hash(&self) -> Option<&str> {
        self.draft_sha256
            .as_deref()
            .map(|h| if h.len() > 8 { &h[..8] } else { h })
    }
}

fn build_card(
    approval_id: String,
    tool: String,
    risk: String,
    tier_str: Option<&str>,
    container: &Value,
    preview: Value,
) -> BoundApprovalCard {
    let tier = ApprovalTier::parse(tier_str, &tool, &preview);
    let is_email_send = tool == "email_send"
        || preview.get("kind").and_then(Value::as_str) == Some("email");
    let draft_sha256 = is_email_send
        .then(|| compute_email_draft_sha256(&effective_email_draft(&preview, container)));

    let raw_summary = container
        .get("summary")
        .or_else(|| preview.get("summary"))
        .and_then(Value::as_str)
        .map(str::to_owned)
        .unwrap_or_else(|| format!("{} ({})", tool, risk));
    let summary = sanitize_terminal_text(&raw_summary);

    let policy_violations = collect_policy_violations(&preview, container);

    let from_addr = preview
        .get("from")
        .or_else(|| container.get("from"))
        .and_then(Value::as_str)
        .map(sanitize_terminal_text)
        .filter(|s| !s.is_empty());

    let to_addrs = normalize_addr_list(preview.get("to").or_else(|| container.get("to")))
        .into_iter()
        .map(|s| sanitize_terminal_text(&s))
        .filter(|s| !s.is_empty())
        .collect();

    let subject = preview
        .get("subject")
        .or_else(|| container.get("subject"))
        .and_then(Value::as_str)
        .map(sanitize_terminal_text);

    let body_preview = preview
        .get("body")
        .or_else(|| container.get("body"))
        .and_then(Value::as_str)
        .map(sanitize_multiline_text);

    let confirm_deadline_secs = container
        .get("confirm_deadline_secs")
        .or_else(|| preview.get("confirm_deadline_secs"))
        .and_then(Value::as_u64);

    BoundApprovalCard {
        approval_id: sanitize_terminal_text(&approval_id),
        tool: sanitize_terminal_text(&tool),
        tier,
        risk: sanitize_terminal_text(&risk),
        summary,
        preview,
        draft_sha256,
        policy_violations,
        is_email_send,
        from_addr,
        to_addrs,
        subject,
        body_preview,
        confirm_deadline_secs,
        visible: true,
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ResolvedApprovalAction {
    pub approval_id: String,
    pub allow: bool,
    pub draft_sha256: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SendCommandDecision {
    Approve(ResolvedApprovalAction),
    Rejected(&'static str),
}

#[derive(Debug, Clone, Default)]
pub struct ApprovalBindingState {
    pub cards: Vec<BoundApprovalCard>,
    pub focused_index: Option<usize>,
    pub armed_email_binding: Option<(String, String)>,
}

impl ApprovalBindingState {
    pub fn new() -> Self {
        Self::default()
    }

    /// Insert or update an approval card in place without ever stealing focus.
    /// Clears `armed_email_binding` if the card's `draft_sha256` changes.
    pub fn upsert_card(&mut self, card: BoundApprovalCard) {
        if let Some(existing) = self
            .cards
            .iter_mut()
            .find(|c| c.approval_id == card.approval_id)
        {
            let hash_changed = existing.draft_sha256 != card.draft_sha256;
            let keep_visible = existing.visible;
            let card_id = card.approval_id.clone();
            let no_longer_eligible =
                !(card.is_email_send || card.tier == ApprovalTier::Strict)
                    || !card.policy_violations.is_empty();
            *existing = card;
            existing.visible = keep_visible;
            if (hash_changed || no_longer_eligible)
                && self
                    .armed_email_binding
                    .as_ref()
                    .is_some_and(|(id, _)| id == &card_id)
            {
                self.armed_email_binding = None;
            }
            return;
        }
        self.cards.push(card);
    }

    pub fn remove_by_id(&mut self, approval_id: &str) -> Option<BoundApprovalCard> {
        let pos = self.cards.iter().position(|c| c.approval_id == approval_id)?;
        let removed = self.cards.remove(pos);
        if self
            .armed_email_binding
            .as_ref()
            .is_some_and(|(id, _)| id == approval_id)
        {
            self.armed_email_binding = None;
        }
        self.focused_index = match self.focused_index {
            Some(idx) if idx == pos => None,
            Some(idx) if idx > pos => Some(idx - 1),
            other => other,
        };
        Some(removed)
    }

    /// Replace cards from a daemon snapshot while preserving focus by `approval_id`
    /// and invalidating any armed email binding whose hash changed or vanished.
    pub fn replace_from_requests(&mut self, requests: &[ApprovalRequest]) {
        let prev_focused_id = self.focused_card().map(|c| c.approval_id.clone());
        let prev_visible: std::collections::HashMap<String, bool> = self
            .cards
            .iter()
            .map(|c| (c.approval_id.clone(), c.visible))
            .collect();

        self.cards = requests
            .iter()
            .map(|req| {
                let mut card = BoundApprovalCard::from_request(req);
                if let Some(&was_visible) = prev_visible.get(&card.approval_id) {
                    card.visible = was_visible;
                }
                card
            })
            .collect();

        self.focused_index = prev_focused_id
            .as_deref()
            .and_then(|id| self.cards.iter().position(|c| c.approval_id == id));

        let binding_still_valid = self.armed_email_binding.as_ref().is_some_and(|(id, hash)| {
            self.cards.iter().any(|c| {
                c.approval_id == *id
                    && (c.is_email_send || c.tier == ApprovalTier::Strict)
                    && c.policy_violations.is_empty()
                    && c.draft_sha256.as_deref() == Some(hash.as_str())
            })
        });
        if !binding_still_valid {
            self.armed_email_binding = None;
        }
    }

    pub fn focused_card(&self) -> Option<&BoundApprovalCard> {
        self.focused_index.and_then(|idx| self.cards.get(idx))
    }

    pub fn focused_visible_id(&self) -> Option<&str> {
        self.focused_card()
            .filter(|c| c.visible)
            .map(|c| c.approval_id.as_str())
    }

    pub fn set_visible_flags(&mut self, visible_ids: &[String]) {
        for card in &mut self.cards {
            card.visible = visible_ids.iter().any(|id| id == &card.approval_id);
        }
        if self
            .armed_email_binding
            .as_ref()
            .is_some_and(|(id, _)| !visible_ids.iter().any(|v| v == id))
        {
            self.armed_email_binding = None;
        }
    }

    pub fn move_focus(&mut self, delta: isize) {
        if self.cards.is_empty() {
            self.focused_index = None;
            self.armed_email_binding = None;
            return;
        }
        let max_idx = self.cards.len() - 1;
        let next = match self.focused_index {
            None => {
                if delta < 0 {
                    max_idx
                } else {
                    0
                }
            }
            Some(idx) => (idx as isize + delta).clamp(0, max_idx as isize) as usize,
        };
        self.focused_index = Some(next);
        self.arm_focused_email();
    }

    pub fn arm_focused_email(&mut self) {
        let next_binding = self.focused_card().and_then(|card| {
            if card.visible
                && (card.is_email_send || card.tier == ApprovalTier::Strict)
                && card.policy_violations.is_empty()
            {
                card.draft_sha256
                    .as_ref()
                    .map(|hash| (card.approval_id.clone(), hash.clone()))
            } else {
                None
            }
        });
        self.armed_email_binding = next_binding;
    }

    /// Resolve `Ctrl+Y` (`allow = true`) or `Ctrl+N` (`allow = false`) strictly
    /// against the focused, visible card (never blind index 0).
    pub fn resolve_hotkey(&self, allow: bool) -> Result<ResolvedApprovalAction, &'static str> {
        let Some(card) = self.focused_card() else {
            return Err("no approval card focused");
        };
        if !card.visible {
            return Err("focused approval card is not visible");
        }
        if allow {
            if card.tier == ApprovalTier::Strict || card.is_email_send {
                return Err("strict email approval requires /send, not hotkey");
            }
            if !card.policy_violations.is_empty() {
                return Err("approval blocked by policy violations");
            }
        }
        Ok(ResolvedApprovalAction {
            approval_id: card.approval_id.clone(),
            allow,
            draft_sha256: card.draft_sha256.clone(),
        })
    }

    /// Resolve `/send` for a strict email approval bound to one `approval_id`
    /// plus its exact canonical draft SHA-256 hash.
    pub fn resolve_send_command(&self, raw_input: &str, pasted: bool) -> SendCommandDecision {
        if pasted {
            return SendCommandDecision::Rejected("pasted /send is blocked; type /send manually");
        }
        if raw_input.trim() != "/send" {
            return SendCommandDecision::Rejected("strict approval requires exact /send command");
        }
        let Some(card) = self.focused_card() else {
            return SendCommandDecision::Rejected("no approval card focused");
        };
        if !card.visible {
            return SendCommandDecision::Rejected("focused approval card is not visible");
        }
        if !(card.tier == ApprovalTier::Strict || card.is_email_send) {
            return SendCommandDecision::Rejected("focused card is not a strict email approval");
        }
        if !card.policy_violations.is_empty() {
            return SendCommandDecision::Rejected("approval blocked by policy violations");
        }
        let Some(current_hash) = card.draft_sha256.as_deref() else {
            return SendCommandDecision::Rejected("missing email draft hash binding");
        };
        let is_armed = self
            .armed_email_binding
            .as_ref()
            .is_some_and(|(id, hash)| id == &card.approval_id && hash == current_hash);
        if !is_armed {
            return SendCommandDecision::Rejected(
                "email draft changed or is not armed; re-focus to review before /send",
            );
        }
        SendCommandDecision::Approve(ResolvedApprovalAction {
            approval_id: card.approval_id.clone(),
            allow: true,
            draft_sha256: Some(current_hash.to_owned()),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn email_request(id: &str, subject: &str, body: &str, violations: Vec<&str>) -> ApprovalRequest {
        ApprovalRequest {
            id: id.to_owned(),
            tool: "email_send".to_owned(),
            risk: "high".to_owned(),
            args: json!({
                "tier": "strict",
                "summary": "Send invoice email",
                "policy_violations": violations,
                "preview": {
                    "kind": "email",
                    "from": "ops@example.local",
                    "to": ["alice@example.local"],
                    "cc": [],
                    "bcc": [],
                    "reply_to": "",
                    "subject": subject,
                    "body": body,
                    "attachments": []
                }
            }),
        }
    }

    fn safe_request(id: &str) -> ApprovalRequest {
        ApprovalRequest {
            id: id.to_owned(),
            tool: "file_list".to_owned(),
            risk: "low".to_owned(),
            args: json!({
                "tier": "safe",
                "summary": "List workspace files"
            }),
        }
    }

    #[test]
    fn email_draft_hash_is_stable_and_sensitive_to_canonical_fields() {
        let a = json!({
            "from": "a@local",
            "to": ["b@local"],
            "cc": [],
            "bcc": [],
            "reply_to": "",
            "subject": "Hello",
            "body": "World",
            "attachments": [],
            "ui_timestamp": 1
        });
        let b = json!({
            "body": "World",
            "subject": "Hello",
            "to": ["b@local"],
            "from": "a@local",
            "ui_timestamp": 999
        });
        assert_eq!(compute_email_draft_sha256(&a), compute_email_draft_sha256(&b));
        assert_eq!(compute_email_draft_sha256(&a).len(), 64);

        let mutated = json!({
            "from": "a@local",
            "to": ["mallory@local"],
            "subject": "Hello",
            "body": "World"
        });
        assert_ne!(
            compute_email_draft_sha256(&a),
            compute_email_draft_sha256(&mutated)
        );
    }

    #[test]
    fn draft_mutation_clears_armed_email_binding() {
        let mut state = ApprovalBindingState::new();
        state.upsert_card(BoundApprovalCard::from_request(&email_request(
            "ap-1", "Draft v1", "Body v1", vec![],
        )));
        state.move_focus(0);
        assert!(state.armed_email_binding.is_some());

        // Mutate draft body in place via upsert_card.
        state.upsert_card(BoundApprovalCard::from_request(&email_request(
            "ap-1", "Draft v1", "Body v2", vec![],
        )));
        assert!(state.armed_email_binding.is_none());
        assert!(matches!(
            state.resolve_send_command("/send", false),
            SendCommandDecision::Rejected(_)
        ));

        // Re-focus arms the updated draft.
        state.arm_focused_email();
        assert!(matches!(
            state.resolve_send_command("/send", false),
            SendCommandDecision::Approve(action) if action.approval_id == "ap-1" && action.allow
        ));
    }

    #[test]
    fn replace_from_requests_preserves_focus_and_invalidates_changed_binding() {
        let mut state = ApprovalBindingState::new();
        state.upsert_card(BoundApprovalCard::from_request(&safe_request("ap-safe")));
        state.upsert_card(BoundApprovalCard::from_request(&email_request(
            "ap-mail", "Q1", "Report", vec![],
        )));
        state.move_focus(0);
        state.move_focus(1);
        assert_eq!(state.focused_visible_id(), Some("ap-mail"));
        assert!(state.armed_email_binding.is_some());

        // Refresh with changed email subject keeps focus on ap-mail but clears binding.
        state.replace_from_requests(&[
            email_request("ap-mail", "Q1 EDITED", "Report", vec![]),
            safe_request("ap-safe"),
        ]);
        assert_eq!(state.focused_visible_id(), Some("ap-mail"));
        assert!(state.armed_email_binding.is_none());
    }

    #[test]
    fn strict_and_policy_violation_gating_and_paste_rejection() {
        let mut state = ApprovalBindingState::new();
        state.upsert_card(BoundApprovalCard::from_request(&email_request(
            "ap-mail", "Hi", "Text", vec![],
        )));

        // Never blindly approves index 0 when nothing is focused.
        assert!(state.resolve_hotkey(true).is_err());

        state.move_focus(0);
        // Hotkey cannot allow strict email, but can deny it.
        assert!(state.resolve_hotkey(true).is_err());
        assert_eq!(
            state.resolve_hotkey(false).unwrap().approval_id,
            "ap-mail"
        );

        // Pasted /send is always rejected.
        assert!(matches!(
            state.resolve_send_command("/send", true),
            SendCommandDecision::Rejected(_)
        ));
        assert!(matches!(
            state.resolve_send_command("/send now", false),
            SendCommandDecision::Rejected(_)
        ));

        // Policy violations block /send even when armed.
        state.upsert_card(BoundApprovalCard::from_request(&email_request(
            "ap-mail",
            "Hi",
            "Text",
            vec!["R3: blocked recipient"],
        )));
        state.arm_focused_email();
        assert!(state.armed_email_binding.is_none());
        assert!(matches!(
            state.resolve_send_command("/send", false),
            SendCommandDecision::Rejected(_)
        ));
    }

    #[test]
    fn ring_event_sanitizes_untrusted_escape_sequences() {
        let data = json!({
            "approval_id": "ap-esc",
            "tool": "email_send",
            "risk": "high",
            "summary": "hi\x1b[31mRED\x1b[0m",
            "preview": {
                "kind": "email",
                "from": "ops@local",
                "to": ["bob@local"],
                "subject": "sub\u{202E}txt.exe",
                "body": "line1\x1b]0;spoof\x07\nline2"
            }
        });
        let card = BoundApprovalCard::from_ring_event(&data).unwrap();
        assert_eq!(card.tier, ApprovalTier::Strict);
        assert!(card.is_email_send);
        assert_eq!(card.summary, "hiRED");
        assert_eq!(card.subject.as_deref(), Some("subtxt.exe"));
        assert_eq!(card.body_preview.as_deref(), Some("line1\nline2"));
        assert_eq!(card.short_hash().unwrap().len(), 8);
    }
}
