//! Phase 2 TUI shell tests: `TestBackend` snapshots across sizes/themes,
//! single-rule pane layout, status-bar truncation, escape-injection safety,
//! non-happy states, bound approval cards, and navigation keys.

use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use serde_json::json;
use sovereign::daemon_client::reconnect::SupervisedUpdate;
use ratatui::backend::TestBackend;
use ratatui::style::Color;
use ratatui::Terminal;
use sovereign::tui::shell::approval_card::{
    compute_email_draft_sha256, ApprovalTier, BoundApprovalCard, SendCommandDecision,
};
use sovereign::tui::shell::render::{build_status_bar_text, render_shell};
use sovereign::tui::shell::state::{
    CommandPaletteState, ConnectionState, FocusPane, RingFeedItem, ShellCommand, ShellOptions,
    ShellState, ViewId,
};
use sovereign::tui::shell::theme::{ColorMode, ThemeId};
use sovereign_types::ApprovalRequest;
use unicode_width::UnicodeWidthStr;

fn make_state(view: ViewId) -> ShellState {
    make_state_with(ShellOptions::default(), ColorMode::TrueColor, true, view)
}

fn make_state_with(
    opts: ShellOptions,
    color_mode: ColorMode,
    unicode: bool,
    view: ViewId,
) -> ShellState {
    let mut state = ShellState::new(opts, color_mode, unicode);
    state.active_view = view;
    state.connection = ConnectionState::Connected;
    state
}

fn happy_snapshot(state: &mut ShellState) {
    state.status.model_resident = Some("model-x".to_owned());
    state.status.vram_used_mb = Some(4300);
    state.status.vram_total_mb = Some(8192);
    state.status.net_label = "air-gapped".to_owned();
    state.status.audit_ok = true;
    state.status.audit_tampered = false;
    state.status.policy_violation = None;
}

fn draw(state: &ShellState, width: u16, height: u16) -> Terminal<TestBackend> {
    let mut terminal = Terminal::new(TestBackend::new(width, height)).unwrap();
    terminal.draw(|frame| render_shell(frame, state)).unwrap();
    terminal
}

fn buffer_lines(terminal: &Terminal<TestBackend>) -> Vec<String> {
    let buffer = terminal.backend().buffer();
    (0..buffer.area.height)
        .map(|y| {
            (0..buffer.area.width)
                .map(|x| buffer.content[buffer.index_of(x, y)].symbol().to_owned())
                .collect::<Vec<_>>()
                .join("")
        })
        .collect()
}

fn buffer_text(terminal: &Terminal<TestBackend>) -> String {
    buffer_lines(terminal).join("\n")
}

fn render_text(state: &ShellState, width: u16, height: u16) -> String {
    buffer_text(&draw(state, width, height))
}

fn key(code: KeyCode) -> KeyEvent {
    KeyEvent::new(code, KeyModifiers::NONE)
}

fn ctrl(ch: char) -> KeyEvent {
    KeyEvent::new(KeyCode::Char(ch), KeyModifiers::CONTROL)
}

fn alt(ch: char) -> KeyEvent {
    KeyEvent::new(KeyCode::Char(ch), KeyModifiers::ALT)
}

fn safe_request(id: &str) -> ApprovalRequest {
    ApprovalRequest {
        id: id.to_owned(),
        tool: "file_list".to_owned(),
        risk: "low".to_owned(),
        args: serde_json::json!({ "tier": "safe", "summary": "List workspace files" }),
    }
}

fn strict_email_request(id: &str, subject: &str, body: &str) -> ApprovalRequest {
    ApprovalRequest {
        id: id.to_owned(),
        tool: "email_send".to_owned(),
        risk: "high".to_owned(),
        args: serde_json::json!({
            "tier": "strict",
            "summary": "Send invoice email",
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

fn ring_item(seq: Option<i64>, kind: &str, text: &str, is_gap: bool) -> RingFeedItem {
    RingFeedItem {
        seq,
        kind: kind.to_owned(),
        text: text.to_owned(),
        is_gap,
    }
}

#[test]
fn snapshots_at_all_sizes_and_themes_render_live_views() {
    for (width, height) in [(80, 24), (120, 36), (180, 50)] {
        for theme_id in [ThemeId::Dark, ThemeId::Light, ThemeId::HighContrast] {
            let opts = ShellOptions {
                theme: theme_id,
                ..ShellOptions::default()
            };

            let mut cockpit = make_state_with(opts.clone(), ColorMode::TrueColor, true, ViewId::Cockpit);
            happy_snapshot(&mut cockpit);
            let text = render_text(&cockpit, width, height);
            assert!(text.contains("Cockpit"), "{theme_id:?} {width}x{height}:\n{text}");

            let mut ring = make_state_with(opts.clone(), ColorMode::TrueColor, true, ViewId::Ring);
            happy_snapshot(&mut ring);
            ring.push_ring_item(ring_item(Some(1), "done", "step finished", false));
            let text = render_text(&ring, width, height);
            assert!(text.contains("Coworkers"), "{theme_id:?} {width}x{height}:\n{text}");
            assert!(text.contains("step finished"));

            let mut approvals =
                make_state_with(opts.clone(), ColorMode::TrueColor, true, ViewId::Approvals);
            approvals.approvals.upsert_card(BoundApprovalCard::from_request(&safe_request("apr-1")));
            let text = render_text(&approvals, width, height);
            assert!(text.contains("Approvals"), "{theme_id:?} {width}x{height}:\n{text}");
        }
    }
}

#[test]
fn no_color_mode_never_paints_fg_or_bg() {
    for (width, height) in [(80, 24), (120, 36), (180, 50)] {
        let mut state = make_state_with(
            ShellOptions::default(),
            ColorMode::NoColor,
            true,
            ViewId::Cockpit,
        );
        happy_snapshot(&mut state);
        state.inspector_visible = true;
        state.approvals.upsert_card(BoundApprovalCard::from_request(&safe_request("apr-1")));
        state.approvals.move_focus(0);
        let terminal = draw(&state, width, height);
        for cell in &terminal.backend().buffer().content {
            assert_eq!(cell.fg, Color::Reset, "{width}x{height} fg");
            assert_eq!(cell.bg, Color::Reset, "{width}x{height} bg");
        }
    }
}

#[test]
fn ascii_fallback_uses_only_ascii_glyphs() {
    let mut state = make_state_with(
        ShellOptions::default(),
        ColorMode::TrueColor,
        false,
        ViewId::Ring,
    );
    happy_snapshot(&mut state);
    state.push_ring_item(ring_item(Some(1), "done", "finished ok", false));
    state.push_ring_item(ring_item(Some(2), "error", "failed badly", false));
    state.push_ring_item(ring_item(Some(3), "token", "streaming", false));
    let text = render_text(&state, 120, 36);
    assert!(
        text.is_ascii(),
        "non-ASCII glyph leaked into ASCII mode:\n{text}"
    );
    assert!(text.contains('|'), "ASCII v-rule missing:\n{text}");
    assert!(text.contains("finished ok"));
}

#[test]
fn wide_layout_uses_single_rules_without_nested_boxes() {
    let mut state = make_state(ViewId::Cockpit);
    happy_snapshot(&mut state);
    state.rail_visible = true;
    state.inspector_visible = true;
    let lines = buffer_lines(&draw(&state, 180, 50));
    let text = lines.join("\n");
    for corner in ['\u{250C}', '\u{2510}', '\u{2514}', '\u{2518}'] {
        assert!(!text.contains(corner), "nested box corner {corner:?}:\n{text}");
    }
    assert!(!text.contains("\u{2502}\u{2502}"), "double v-rule:\n{text}");
    let ruled = lines.iter().filter(|line| line.contains('\u{2502}')).count();
    assert!(ruled >= 40, "expected v-rules on most body rows, got {ruled}:\n{text}");
    assert!(
        lines.iter().any(|line| line.matches('\u{2500}').count() >= 100),
        "expected a full-width h-rule:\n{text}"
    );
}

#[test]
fn status_bar_truncation_drops_lowest_priority_first() {
    let mut state = make_state(ViewId::Cockpit);
    happy_snapshot(&mut state);
    state.status.model_resident = Some("m".repeat(48));
    state.approvals.upsert_card(BoundApprovalCard::from_request(&safe_request("apr-safe")));
    state.approvals.upsert_card(BoundApprovalCard::from_request(&strict_email_request(
        "apr-mail",
        "Hi",
        "Body",
    )));

    let wide = build_status_bar_text(&state, 180);
    assert!(UnicodeWidthStr::width(wide.as_str()) <= 180, "{wide}");
    assert!(wide.contains("2 pending (1 strict)"), "{wide}");
    assert!(wide.contains("air-gapped"), "{wide}");
    assert!(wide.contains("audit ok"), "{wide}");
    assert!(wide.contains("4.2/8.0 GB"), "{wide}");
    assert!(wide.contains("Ctrl+K"), "{wide}");

    let at_110 = build_status_bar_text(&state, 110);
    assert!(UnicodeWidthStr::width(at_110.as_str()) <= 110, "{at_110}");
    assert!(at_110.contains("4.2/8.0 GB"), "{at_110}");
    assert!(!at_110.contains("Ctrl+K"), "hints drop first: {at_110}");

    let at_80 = build_status_bar_text(&state, 80);
    assert!(UnicodeWidthStr::width(at_80.as_str()) <= 80, "{at_80}");
    assert!(at_80.contains("audit ok"), "{at_80}");
    assert!(!at_80.contains("GB"), "model+VRAM drops before audit: {at_80}");

    let at_40 = build_status_bar_text(&state, 40);
    assert!(UnicodeWidthStr::width(at_40.as_str()) <= 40, "{at_40}");
    assert!(at_40.contains("air-gapped"), "{at_40}");
    assert!(!at_40.contains("audit ok"), "audit drops before net scope: {at_40}");

    let at_25 = build_status_bar_text(&state, 25);
    assert!(UnicodeWidthStr::width(at_25.as_str()) <= 25, "{at_25}");
    assert!(at_25.contains("2 pending"), "{at_25}");
    assert!(!at_25.contains("air-gapped"), "net scope drops before pending: {at_25}");
}

#[test]
fn status_bar_danger_segment_is_never_truncated() {
    let mut state = make_state(ViewId::Cockpit);
    state.status.net_label = "VIOLATION".to_owned();
    state.status.audit_tampered = true;
    state.status.audit_ok = false;
    state.status.policy_violation = Some("VIOLATION".to_owned());

    // Both dangers survive even when the intact segment exceeds the width.
    let at_25 = build_status_bar_text(&state, 25);
    assert!(at_25.contains("VIOLATION"), "{at_25}");
    assert!(at_25.contains("AUDIT TAMPERED"), "{at_25}");

    let at_40 = build_status_bar_text(&state, 40);
    assert!(at_40.contains("VIOLATION"), "{at_40}");
    assert!(at_40.contains("AUDIT TAMPERED"), "{at_40}");
    assert!(UnicodeWidthStr::width(at_40.as_str()) <= 40, "{at_40}");

    let mut tampered_only = make_state(ViewId::Cockpit);
    tampered_only.status.net_label = "air-gapped".to_owned();
    tampered_only.status.audit_tampered = true;
    tampered_only.status.audit_ok = false;
    assert_eq!(build_status_bar_text(&tampered_only, 10), "AUDIT TAMPERED");
}

#[test]
fn escape_injection_is_sanitized_in_ring_and_cockpit() {
    let evil = "ok\x1b[31mRED\x1b[0m \u{009B}31mC1 \x1b]0;spoof\x07OSC \x1bPdcs\x1b\\ \u{202E}txt.exe \u{061C}bidi \u{2066}iso";
    let mut ring = make_state(ViewId::Ring);
    ring.push_ring_item(ring_item(Some(1), "token", evil, false));
    let text = render_text(&ring, 120, 36);
    assert_ring_text_safe(&text);
    assert!(text.contains("RED"), "{text}");
    assert!(text.contains("txt.exe"), "{text}");

    let mut cockpit = make_state(ViewId::Cockpit);
    cockpit.status.model_resident = Some(evil.to_owned());
    cockpit.status.net_label = "air-gapped".to_owned();
    cockpit.status.audit_ok = true;
    let text = render_text(&cockpit, 120, 36);
    assert_ring_text_safe(&text);
    assert!(text.contains("RED"), "{text}");
    let mut term = Terminal::new(TestBackend::new(120, 36)).unwrap();
    term.draw(|f| render_shell(f, &cockpit)).unwrap();
    for cell in term.backend().buffer().content() {
        for ch in cell.symbol().chars() {
            assert!(!ch.is_control(), "control char {ch:?} leaked in cell symbol");
        }
    }
}

fn assert_ring_text_safe(text: &str) {
    assert!(!text.contains('\x1b'), "raw ESC leaked:\n{text}");
    for ch in text.chars() {
        if ch == '\n' {
            continue;
        }
        assert!(!ch.is_control(), "control char {ch:?} leaked:\n{text}");
        assert_ne!(ch, '\u{202E}', "bidi override leaked:\n{text}");
        assert_ne!(ch, '\u{061C}', "arabic letter mark leaked:\n{text}");
        assert_ne!(ch, '\u{009B}', "C1 CSI leaked:\n{text}");
        assert_ne!(ch, '\u{2066}', "bidi isolate leaked:\n{text}");
    }
}

#[test]
fn cockpit_shows_health_model_vram_and_pending_counts() {
    let mut state = make_state(ViewId::Cockpit);
    happy_snapshot(&mut state);
    state.status.instance_id = Some("inst-abc-123".to_owned());
    state.status.gpu_queue_depth = Some(2);
    state.status.kb_mode = Some("hybrid".to_owned());
    state.status.sandbox_tier = Some("restricted".to_owned());
    state.base_url = Some("http://127.0.0.1:7341".to_owned());
    let text = render_text(&state, 120, 36);
    assert!(text.contains("connected"), "{text}");
    assert!(text.contains("inst-abc-123"), "{text}");
    assert!(text.contains("hybrid"), "{text}");
    assert!(text.contains("restricted"), "{text}");
    assert!(text.contains("127.0.0.1:7341"), "{text}");
    assert!(text.contains("model-x"), "{text}");
    assert!(text.contains("4.2/8.0 GB"), "{text}");
    assert!(text.contains("GPU queue"), "{text}");
    assert!(text.contains("audit ok"), "{text}");
    assert!(text.contains("air-gapped"), "{text}");
    assert!(text.contains("0 pending (0 strict)"), "{text}");
    assert!(text.contains("kb_mode"), "{text}");
    assert!(text.contains("sandbox_tier"), "{text}");
}

#[test]
fn ring_shows_status_glyphs_markers_dry_run_and_filter() {
    let mut state = make_state(ViewId::Ring);
    state.active_run_id = Some("run-42".to_owned());
    state.dry_run = true;
    state.push_ring_item(ring_item(Some(1), "done", "step finished", false));
    state.push_ring_item(ring_item(Some(2), "error", "timeout waiting", false));
    state.push_ring_item(ring_item(Some(3), "token", "streaming text", false));
    state.push_ring_item(ring_item(Some(4), "gap", "missed seq 3", true));
    state.push_ring_item(ring_item(None, "status", "daemon restarted; re-synced", true));
    state.push_ring_item(ring_item(None, "snapshot", "run snapshot: running", false));
    let text = render_text(&state, 120, 36);
    assert!(text.contains("run-42"), "{text}");
    assert!(text.contains("[dry-run]"), "{text}");
    assert!(text.contains('\u{2713}'), "done glyph:\n{text}");
    assert!(text.contains('\u{2717}'), "failed glyph:\n{text}");
    assert!(text.contains("missed seq 3"), "{text}");
    assert!(text.contains("[GAP]"), "{text}");
    assert!(text.contains("[INSTANCE RESET]"), "{text}");
    assert!(text.contains("[SNAPSHOT]"), "{text}");

    state.filter_query = "timeout".to_owned();
    state.filter_active = true;
    let filtered = render_text(&state, 120, 36);
    assert!(filtered.contains("filter: timeout"), "{filtered}");
    assert!(filtered.contains("timeout waiting"), "{filtered}");
    assert!(!filtered.contains("step finished"), "filter must hide non-matches:\n{filtered}");
}

#[test]
fn phase4_views_render_real_views_instead_of_placeholder() {
    for view in [
        ViewId::Code,
        ViewId::Vault,
        ViewId::Models,
        ViewId::Monitor,
        ViewId::Activity,
        ViewId::Settings,
        ViewId::Inbox,
        ViewId::Mail,
        ViewId::Routines,
        ViewId::Contacts,
        ViewId::Memory,
        ViewId::Chat,
        ViewId::Knowledge,
        ViewId::Library,
        ViewId::Evidence,
        ViewId::Artifacts,
    ] {
        let state = make_state(view);
        let text = render_text(&state, 120, 36);
        assert!(text.contains(view.label()), "missing label for {view:?}:\n{text}");
        assert!(
            !text.contains("Scheduled for Phase 4"),
            "view {view:?} still shows Phase 4 placeholder:\n{text}"
        );
    }
}

#[test]
fn all_non_happy_states_are_visible() {
    // empty
    let empty_ring = make_state(ViewId::Ring);
    assert!(render_text(&empty_ring, 120, 36).contains("No ring activity yet."));
    let empty_approvals = make_state(ViewId::Approvals);
    assert!(render_text(&empty_approvals, 120, 36).contains("No pending approvals."));

    // loading (fresh state default)
    let mut loading = make_state(ViewId::Ring);
    loading.connection = ConnectionState::Loading;
    assert!(render_text(&loading, 120, 36).contains("Loading"));

    // reconnecting with attempt + backoff
    let mut reconnecting = make_state(ViewId::Ring);
    reconnecting.connection = ConnectionState::Reconnecting {
        attempt: 3,
        next_retry_ms: 1500,
        reason: "link down".to_owned(),
    };
    let text = render_text(&reconnecting, 120, 36);
    assert!(text.contains("Reconnecting"), "{text}");
    assert!(text.contains("attempt 3"), "{text}");
    assert!(text.contains("1500"), "{text}");
    assert!(text.contains("link down"), "{text}");

    // disconnected
    let mut disconnected = make_state(ViewId::Cockpit);
    disconnected.connection = ConnectionState::Disconnected {
        reason: "stream gone".to_owned(),
    };
    let text = render_text(&disconnected, 120, 36);
    assert!(text.contains("Disconnected: stream gone"), "{text}");

    // daemon-down
    let mut down = make_state(ViewId::Cockpit);
    down.connection = ConnectionState::DaemonDown {
        reason: "connection refused".to_owned(),
    };
    let text = render_text(&down, 120, 36);
    assert!(text.contains("Daemon down: connection refused"), "{text}");

    // stale-data badge
    let mut stale = make_state(ViewId::Cockpit);
    stale.connection = ConnectionState::Stale { age_secs: 42 };
    assert!(render_text(&stale, 120, 36).contains("stale 42s"));
}

#[test]
fn terminal_too_small_guard_keeps_safety_status_bar() {
    let mut state = make_state(ViewId::Cockpit);
    state.status.audit_tampered = true;
    state.status.audit_ok = false;
    state.status.net_label = "air-gapped".to_owned();

    for (width, height) in [(79, 23), (40, 10), (80, 23), (79, 24)] {
        let lines = buffer_lines(&draw(&state, width, height));
        let text = lines.join("\n");
        assert!(
            text.contains("Resize terminal to at least 80x24"),
            "{width}x{height}:\n{text}"
        );
        let last = lines.last().expect("rows");
        assert!(
            last.contains("AUDIT TAMPERED"),
            "{width}x{height} safety bar lost:\n{text}"
        );
    }
}

#[test]
fn approvals_safe_card_renders_bound_hotkey_hints() {
    let mut state = make_state(ViewId::Approvals);
    state
        .approvals
        .upsert_card(BoundApprovalCard::from_request(&safe_request("apr-safe-1")));
    state.approvals.move_focus(0);
    let text = render_text(&state, 120, 36);
    assert!(text.contains("apr-safe-1"), "{text}");
    assert!(text.contains("file_list"), "{text}");
    assert!(text.contains("List workspace files"), "{text}");
    assert!(
        text.contains("[Ctrl+Y] Allow focused   [Ctrl+N] Deny focused"),
        "{text}"
    );
}

#[test]
fn approvals_strict_email_card_renders_draft_and_send_hint() {
    let mut state = make_state(ViewId::Approvals);
    let card = BoundApprovalCard::from_request(&strict_email_request(
        "apr-mail-1",
        "Invoice ready",
        "Hello Alice,\nTotal due.",
    ));
    assert_eq!(card.tier, ApprovalTier::Strict);
    assert!(card.is_email_send);
    let short_hash = card.short_hash().expect("draft hash").to_owned();
    state.approvals.upsert_card(card);
    state.approvals.move_focus(0);
    let text = render_text(&state, 120, 36);
    assert!(text.contains("apr-mail-1"), "{text}");
    assert!(text.contains("ops@example.local"), "{text}");
    assert!(text.contains("alice@example.local"), "{text}");
    assert!(text.contains("Invoice ready"), "{text}");
    assert!(text.contains("Hello Alice,"), "{text}");
    assert!(text.contains(&short_hash), "short fingerprint missing:\n{text}");
    assert!(
        text.contains("Type /send to approve (Ctrl+Y disabled for strict email)"),
        "{text}"
    );
    assert!(!text.contains("[Ctrl+Y] Allow focused"), "{text}");
}

#[test]
fn approvals_policy_violations_are_rendered() {
    let mut state = make_state(ViewId::Approvals);
    let mut request = strict_email_request("apr-mail-2", "Hi", "Body");
    request.args["policy_violations"] = serde_json::json!(["R3: blocked recipient"]);
    state
        .approvals
        .upsert_card(BoundApprovalCard::from_request(&request));
    state.approvals.move_focus(0);
    let text = render_text(&state, 120, 36);
    assert!(text.contains("R3: blocked recipient"), "{text}");
}

#[test]
fn hotkeys_bind_strictly_to_focused_visible_card() {
    let mut state = make_state(ViewId::Approvals);
    state.approvals.upsert_card(BoundApprovalCard::from_request(&safe_request("apr-1")));
    state.approvals.upsert_card(BoundApprovalCard::from_request(&safe_request("apr-2")));

    // Nothing focused yet: Ctrl+Y must not blindly approve index 0.
    assert!(state.handle_key(ctrl('y')).is_empty());

    state.approvals.move_focus(0);
    let allow = state.handle_key(ctrl('y'));
    assert_eq!(allow.len(), 1);
    match &allow[0] {
        ShellCommand::SubmitApproval(action) => {
            assert_eq!(action.approval_id, "apr-1");
            assert!(action.allow);
        }
        other => panic!("unexpected command: {other:?}"),
    }

    // Focus moves to the second card; the hotkey follows focus.
    state.approvals.move_focus(1);
    let deny = state.handle_key(ctrl('n'));
    assert_eq!(deny.len(), 1);
    match &deny[0] {
        ShellCommand::SubmitApproval(action) => {
            assert_eq!(action.approval_id, "apr-2");
            assert!(!action.allow);
        }
        other => panic!("unexpected command: {other:?}"),
    }

    // Invisible focused card cannot be resolved by hotkey.
    state.approvals.cards[1].visible = false;
    assert!(state.approvals.resolve_hotkey(true).is_err());
    assert!(state.handle_key(ctrl('y')).is_empty());
}

#[test]
fn strict_email_ignores_ctrl_y_and_send_is_hash_bound() {
    let mut state = make_state(ViewId::Approvals);
    let card = BoundApprovalCard::from_request(&strict_email_request(
        "apr-mail",
        "Invoice ready",
        "Body v1",
    ));
    let expected_hash = compute_email_draft_sha256(&card.preview);
    state.approvals.upsert_card(card);
    state.approvals.move_focus(0);

    // Ctrl+Y never allows a strict email card.
    assert!(state.handle_key(ctrl('y')).is_empty());
    assert!(state.approvals.resolve_hotkey(true).is_err());

    // Typing /send approves only the armed (approval_id, hash) binding.
    state.composer = "/send".to_owned();
    let commands = state.submit_composer();
    assert_eq!(commands.len(), 1);
    match &commands[0] {
        ShellCommand::SubmitApproval(action) => {
            assert_eq!(action.approval_id, "apr-mail");
            assert!(action.allow);
            assert_eq!(action.draft_sha256.as_deref(), Some(expected_hash.as_str()));
        }
        other => panic!("unexpected command: {other:?}"),
    }
}

#[test]
fn draft_mutation_invalidates_armed_send() {
    let mut state = make_state(ViewId::Approvals);
    state.approvals.upsert_card(BoundApprovalCard::from_request(&strict_email_request(
        "apr-mail",
        "Invoice ready",
        "Body v1",
    )));
    state.approvals.move_focus(0);
    assert!(state.approvals.armed_email_binding.is_some());

    // Same approval, edited draft: upsert clears the armed binding.
    state.approvals.upsert_card(BoundApprovalCard::from_request(&strict_email_request(
        "apr-mail",
        "Invoice ready",
        "Body v2 EDITED",
    )));
    assert!(state.approvals.armed_email_binding.is_none());
    assert!(matches!(
        state.approvals.resolve_send_command("/send", false),
        SendCommandDecision::Rejected(_)
    ));

    state.composer = "/send".to_owned();
    assert!(state.submit_composer().is_empty(), "stale binding must not approve");

    // Re-focusing arms the new draft, and /send works again.
    state.approvals.arm_focused_email();
    assert!(matches!(
        state.approvals.resolve_send_command("/send", false),
        SendCommandDecision::Approve(_)
    ));
}

#[test]
fn pasted_send_is_rejected() {
    let mut state = make_state(ViewId::Approvals);
    state.approvals.upsert_card(BoundApprovalCard::from_request(&strict_email_request(
        "apr-mail",
        "Hi",
        "Body",
    )));
    state.approvals.move_focus(0);

    assert!(matches!(
        state.approvals.resolve_send_command("/send", true),
        SendCommandDecision::Rejected(_)
    ));

    let commands = state.handle_paste("/send");
    assert!(commands.is_empty());
    assert!(state.composer_pasted_send_blocked);
    assert!(
        state.banner.as_ref().is_some_and(|(_, is_error)| *is_error),
        "paste of /send must raise an error banner"
    );

    // Even if the text ends up in the composer, submit stays blocked.
    state.composer = "/send".to_owned();
    assert!(state.submit_composer().is_empty());
}

#[test]
fn navigation_ctrl_k_palette_and_esc_close() {
    let mut state = make_state(ViewId::Ring);
    assert!(state.handle_key(ctrl('k')).is_empty());
    assert!(state.palette.open);
    assert!(state.handle_key(key(KeyCode::Esc)).is_empty());
    assert!(!state.palette.open);
}

#[test]
fn palette_modal_renders_filtered_items() {
    let mut state = make_state(ViewId::Ring);
    state.palette = CommandPaletteState::with_default_items();
    state.palette.open = true;
    state.palette.query = "cock".to_owned();
    state.palette.selected_index = 0;
    let text = render_text(&state, 120, 36);
    assert!(text.contains("Command Palette"), "{text}");
    assert!(text.contains("Cockpit"), "{text}");
}

#[test]
fn navigation_f2_f3_toggles_and_backslash_guard() {
    let mut state = make_state(ViewId::Ring);
    assert!(!state.inspector_visible);
    state.handle_key(key(KeyCode::F(2)));
    assert!(state.inspector_visible);
    state.handle_key(key(KeyCode::Char('\\')));
    assert!(!state.inspector_visible);

    // Backslash toggles in normal mode but types in the composer.
    state.handle_key(key(KeyCode::F(2)));
    assert!(state.inspector_visible);
    state.handle_key(key(KeyCode::Char(':')));
    assert_eq!(state.focus, FocusPane::Composer);
    state.handle_key(key(KeyCode::Char('\\')));
    assert!(state.inspector_visible);
    assert_eq!(state.composer, "\\");

    state.handle_key(key(KeyCode::Esc));
    assert_eq!(state.focus, FocusPane::Main);
    state.handle_key(key(KeyCode::F(3)));
    assert!(!state.rail_visible);
    state.handle_key(key(KeyCode::F(3)));
    assert!(state.rail_visible);
}

#[test]
fn navigation_f4_loopback_vs_remote_dive_hud() {
    let mut local = make_state(ViewId::Ring);
    assert!(local.dive_available);
    local.handle_key(key(KeyCode::F(4)));
    assert!(local.dive_hud_open);
    let text = render_text(&local, 120, 36);
    assert!(text.contains("Dive inactive"), "{text}");
    assert!(!text.contains("unavailable (loopback-only)"), "{text}");

    let opts = ShellOptions {
        base_url: Some("http://10.0.0.5:7341".to_owned()),
        ..ShellOptions::default()
    };
    let mut remote = make_state_with(opts, ColorMode::TrueColor, true, ViewId::Ring);
    assert!(!remote.dive_available);
    remote.handle_key(key(KeyCode::F(4)));
    assert!(remote.dive_hud_open);
    let text = render_text(&remote, 120, 36);
    assert!(text.contains("unavailable (loopback-only)"), "{text}");
}

#[test]
fn navigation_alt_digits_and_g_chords() {
    let mut state = make_state(ViewId::Ring);
    state.handle_key(alt('1'));
    assert_eq!(state.active_view, ViewId::Cockpit);
    state.handle_key(alt('3'));
    assert_eq!(state.active_view, ViewId::Approvals);
    state.handle_key(alt('9'));
    assert_eq!(state.active_view, ViewId::Vault);
    state.handle_key(alt('0'));
    assert_eq!(state.active_view, ViewId::Settings);

    state.handle_key(key(KeyCode::Char('g')));
    state.handle_key(key(KeyCode::Char('k')));
    assert_eq!(state.active_view, ViewId::Cockpit);
    state.handle_key(key(KeyCode::Char('g')));
    state.handle_key(key(KeyCode::Char('r')));
    assert_eq!(state.active_view, ViewId::Ring);
    state.handle_key(key(KeyCode::Char('g')));
    state.handle_key(key(KeyCode::Char('q')));
    assert_eq!(state.active_view, ViewId::Approvals);
}

#[test]
fn navigation_tab_cycles_focus_and_shift_tab_reverses() {
    let mut state = make_state(ViewId::Ring);
    assert_eq!(state.focus, FocusPane::Main);
    // Inspector hidden: cycle is Main -> Composer -> Rail -> Main.
    state.handle_key(key(KeyCode::Tab));
    assert_eq!(state.focus, FocusPane::Composer);
    state.handle_key(key(KeyCode::Tab));
    assert_eq!(state.focus, FocusPane::Rail);
    state.handle_key(key(KeyCode::Tab));
    assert_eq!(state.focus, FocusPane::Main);
    state.handle_key(key(KeyCode::BackTab));
    assert_eq!(state.focus, FocusPane::Rail);
}

#[test]
fn navigation_help_sheet_opens_and_closes() {
    let mut state = make_state(ViewId::Ring);
    state.handle_key(key(KeyCode::Char('?')));
    assert!(state.help_open);
    let text = render_text(&state, 120, 36);
    assert!(text.contains("Command Palette"), "{text}");
    assert!(text.contains("Dive emergency stop"), "{text}");
    state.handle_key(key(KeyCode::Esc));
    assert!(!state.help_open);
}

#[test]
fn navigation_ctrl_x_cancels_active_run_only_with_id() {
    let mut state = make_state(ViewId::Ring);
    state.active_run_id = Some("run-9".to_owned());
    let commands = state.handle_key(ctrl('x'));
    assert_eq!(
        commands,
        vec![ShellCommand::CancelRingRun {
            run_id: Some("run-9".to_owned())
        }]
    );
}

#[test]
fn navigation_double_esc_dive_stop_only_when_dive_active() {
    let mut state = make_state(ViewId::Ring);
    assert!(!state.dive_active);
    assert!(state.handle_key(key(KeyCode::Esc)).is_empty());
    assert!(state.handle_key(key(KeyCode::Esc)).is_empty());

    state.dive_active = true;
    assert!(state.handle_key(key(KeyCode::Esc)).is_empty());
    assert_eq!(
        state.handle_key(key(KeyCode::Esc)),
        vec![ShellCommand::DiveEmergencyStop]
    );
}

#[test]
fn navigation_ctrl_c_quits() {
    let mut state = make_state(ViewId::Ring);
    assert_eq!(state.handle_key(ctrl('c')), vec![ShellCommand::Quit]);
    assert!(state.should_quit);
}


#[test]
fn approval_card_reads_nested_mail_policy_violations_and_fail_closed_ok_false() {
    let ev = json!({
        "id": "apr_pol_1",
        "tool": "email_send",
        "tier": "strict",
        "risk": "high",
        "preview": {
            "kind": "email",
            "to": ["alice@example.com"],
            "subject": "Hi",
            "body": "Body",
            "policy": {
                "ok": false,
                "violations": ["recipient outside allowlist"]
            }
        }
    });
    let card = BoundApprovalCard::from_ring_event(&ev).expect("card");
    assert_eq!(card.policy_violations, vec!["recipient outside allowlist"]);

    let ev_empty = json!({
        "id": "apr_pol_2",
        "tool": "email_send",
        "tier": "strict",
        "risk": "high",
        "preview": {
            "kind": "email",
            "to": ["alice@example.com"],
            "policy": { "ok": false, "violations": [] }
        }
    });
    let card2 = BoundApprovalCard::from_ring_event(&ev_empty).expect("card2");
    assert!(!card2.policy_violations.is_empty(), "ok=false must fail closed");
}

#[test]
fn split_paste_send_is_blocked_and_slash_commands_require_word_boundary() {
    let mut state = make_state(ViewId::Approvals);
    let card = BoundApprovalCard::from_ring_event(&json!({
        "id": "apr_split_1",
        "tool": "email_send",
        "tier": "strict",
        "risk": "high",
        "preview": { "kind": "email", "to": ["a@b.com"], "subject": "S", "body": "B" }
    }))
    .expect("card");
    state.approvals.upsert_card(card);
    state.approvals.set_visible_flags(&["apr_split_1".to_owned()]);

    state.handle_paste("/se");
    state.focus = FocusPane::Composer;
    state.composer.push_str("nd");
    let cmds = state.submit_composer();
    assert!(cmds.is_empty(), "split paste /se + typed nd must never approve /send");
    assert!(state.banner.as_ref().is_some_and(|(_, err)| *err));

    state.composer = "/ringo hello".to_owned();
    let cmds = state.submit_composer();
    assert_eq!(
        cmds,
        vec![ShellCommand::StartRingRun {
            prompt: "/ringo hello".to_owned(),
            dry_run: false
        }]
    );
}

#[test]
fn modals_block_approval_hotkeys_and_alt_jumps() {
    let mut state = make_state(ViewId::Approvals);
    let card = BoundApprovalCard::from_ring_event(&json!({
        "id": "apr_modal_1",
        "tool": "read_file",
        "tier": "confirm",
        "risk": "medium",
        "preview": {}
    }))
    .expect("card");
    state.approvals.upsert_card(card);
    state.approvals.set_visible_flags(&["apr_modal_1".to_owned()]);

    state.palette.open_reset();
    assert!(state.handle_key(ctrl('y')).is_empty());
    assert!(state.handle_key(ctrl('n')).is_empty());
    assert!(state.handle_key(alt('1')).is_empty());
    assert_eq!(state.active_view, ViewId::Approvals);

    state.palette.close();
    state.help_open = true;
    assert!(state.handle_key(ctrl('y')).is_empty());
    assert!(state.handle_key(alt('2')).is_empty());
    assert_eq!(state.active_view, ViewId::Approvals);
}

#[test]
fn snapshot_update_reads_nested_run_status_and_pending_approval_without_stealing_focus() {
    let mut state = make_state(ViewId::Cockpit);
    state.active_run_id = Some("rr_snap_1".to_owned());
    let snap = json!({
        "run": { "status": "waiting_approval" },
        "pending_approval": {
            "id": "apr_snap_1",
            "tool": "write_file",
            "tier": "confirm",
            "risk": "medium",
            "preview": { "path": "notes.md" }
        }
    });
    state.apply_ring_update(&SupervisedUpdate::Snapshot(snap));
    assert_eq!(state.active_view, ViewId::Cockpit, "must not steal focus");
    assert_eq!(state.approvals.cards.len(), 1);
    assert_eq!(state.approvals.cards[0].approval_id, "apr_snap_1");
    assert!(state
        .ring_feed
        .iter()
        .any(|i| i.kind == "snapshot" && i.text.contains("waiting_approval")));

    state.apply_ring_update(&SupervisedUpdate::Snapshot(json!({
        "run": { "status": "completed" }
    })));
    assert!(state.active_run_id.is_none());
}

#[test]
fn shell_options_carry_bot_and_safe_auto_approve() {
    let opts = ShellOptions {
        bot: Some("analyst".to_owned()),
        auto_approve_safe: true,
        ..ShellOptions::default()
    };
    let state = make_state_with(opts, ColorMode::TrueColor, true, ViewId::Cockpit);
    assert_eq!(state.bot.as_deref(), Some("analyst"));
    assert!(state.auto_approve_safe);
}

#[test]
fn wt_session_enables_truecolor_unless_disabled() {
    assert_eq!(
        ColorMode::detect_from_env_with_wt(false, None, None, None, Some("guid-123")),
        ColorMode::TrueColor
    );
    assert_eq!(
        ColorMode::detect_from_env_with_wt(false, Some(""), None, None, Some("guid-123")),
        ColorMode::TrueColor
    );
    assert_eq!(
        ColorMode::detect_from_env_with_wt(false, Some("1"), None, None, Some("guid-123")),
        ColorMode::NoColor
    );
    assert_eq!(
        ColorMode::detect_from_env_with_wt(true, None, None, None, Some("guid-123")),
        ColorMode::NoColor
    );
    assert_eq!(
        ColorMode::detect_from_env_with_wt(false, None, None, Some("dumb"), Some("guid-123")),
        ColorMode::NoColor
    );
}

#[test]
fn rail_groups_and_vram_gauge_render_on_tall_terminal() {
    let mut state = make_state(ViewId::Cockpit);
    happy_snapshot(&mut state);
    state.rail_visible = true;
    state.inspector_visible = true;
    let text = render_text(&state, 120, 36);
    assert!(text.contains("WORK"), "{text}");
    assert!(text.contains("KNOWLEDGE"), "{text}");
    assert!(text.contains("SYSTEM"), "{text}");
    assert!(text.contains("INSPECTOR"), "{text}");
    assert!(text.contains("█"), "expected VRAM gauge fill:\n{text}");
    assert!(text.contains("RUNTIME & GPU"), "{text}");
}

#[test]
fn all_view_icons_are_single_cell_and_ascii_safe() {
    use sovereign::tui::shell::render::view_icon;
    for view in ViewId::ALL {
        let u = view_icon(view, true);
        assert_eq!(
            UnicodeWidthStr::width(u),
            1,
            "unicode icon for {view:?} ({u:?}) must be width 1"
        );
        let a = view_icon(view, false);
        assert!(a.is_ascii(), "ascii icon for {view:?} ({a:?}) must be ASCII");
        assert_eq!(
            UnicodeWidthStr::width(a),
            1,
            "ascii icon for {view:?} ({a:?}) must be width 1"
        );
    }
}

#[test]
fn cockpit_renders_rounded_kpi_cards_wordmark_and_composer_box() {
    let mut state = make_state(ViewId::Cockpit);
    happy_snapshot(&mut state);
    state.rail_visible = true;
    let text = render_text(&state, 180, 50);
    // Wordmark subtitle + diamond section headers + rounded KPI cards + rounded composer box
    assert!(text.contains("SOVEREIGN LOCAL MISSION CONTROL"), "{text}");
    assert!(text.contains('◆'), "expected diamond section header:\n{text}");
    assert!(text.contains("MODEL & VRAM"), "{text}");
    assert!(text.contains("APPROVALS"), "{text}");
    assert!(text.contains("SECURITY"), "{text}");
    assert!(text.contains('╭') && text.contains('╯'), "expected rounded box borders:\n{text}");
    assert!(text.contains("Prompt"), "expected always-visible composer box:\n{text}");
    assert!(text.contains("Palette"), "expected keycap bottom bar hints:\n{text}");
    // No square box corners anywhere in wide cockpit
    for corner in ['\u{250C}', '\u{2510}', '\u{2514}', '\u{2518}'] {
        assert!(!text.contains(corner), "forbidden square corner {corner:?}:\n{text}");
    }
}

#[test]
fn settings_is_bottom_pinned_and_rail_shows_live_counts() {
    let mut state = make_state(ViewId::Cockpit);
    happy_snapshot(&mut state);
    state.approvals.upsert_card(BoundApprovalCard::from_request(&safe_request("apr-1")));
    state.views.workspace.inbox_needs_you = 3;
    state.views.vault.sources.push(sovereign::tui::shell::views::vault::VaultSourceRow {
        source_id: "src-1".to_owned(),
        scope: "ops".to_owned(),
        kind: "folder".to_owned(),
        location: "/ops".to_owned(),
        clearance: "internal".to_owned(),
        enabled: true,
    });
    let lines = buffer_lines(&draw(&state, 120, 40));
    let text = lines.join("\n");
    assert!(text.contains("#1"), "expected Approvals #1 badge:\n{text}");
    // Settings should appear near the bottom of the rail (below Activity)
    let activity_row = lines.iter().position(|l| l.contains("Activity")).expect("Activity row");
    let settings_row = lines.iter().position(|l| l.contains("Settings")).expect("Settings row");
    assert!(
        settings_row > activity_row + 1,
        "Settings ({settings_row}) should be separated/bottom-pinned below Activity ({activity_row})"
    );
}

#[test]
fn cockpit_ascii_and_no_color_with_kpi_cards_and_composer_box() {
    let mut state = make_state_with(
        ShellOptions::default(),
        ColorMode::NoColor,
        false,
        ViewId::Cockpit,
    );
    happy_snapshot(&mut state);
    let term = draw(&state, 140, 42);
    let text = buffer_text(&term);
    assert!(text.is_ascii(), "non-ASCII leaked into Cockpit:\n{text}");
    assert!(text.contains("MODEL & VRAM"), "{text}");
    assert!(text.contains("Prompt"), "{text}");
    for cell in &term.backend().buffer().content {
        assert_eq!(cell.fg, Color::Reset, "fg must be Reset in NoColor");
        assert_eq!(cell.bg, Color::Reset, "bg must be Reset in NoColor");
    }
}

#[test]
fn mouse_hit_map_matches_rendered_rail_composer_and_respects_modals() {
    use crossterm::event::{MouseButton, MouseEvent, MouseEventKind};
    use ratatui::layout::Rect;
    use sovereign::tui::shell::render::compute_hit_map;

    let mut state = make_state(ViewId::Cockpit);
    happy_snapshot(&mut state);
    state.rail_visible = true;
    let area = Rect::new(0, 0, 120, 40);
    let lines = buffer_lines(&draw(&state, area.width, area.height));
    let hits = compute_hit_map(area, &state);

    // Every mapped rail row actually contains the view's label in the rendered buffer.
    for &(y, view) in &hits.rail_rows {
        let row_text = &lines[y as usize];
        assert!(
            row_text.contains(view.label()),
            "hit map row {y} expected {:?}, got {row_text:?}",
            view.label()
        );
    }

    // Left-clicking Settings in the rail switches straight to Settings.
    let settings_y = hits
        .rail_rows
        .iter()
        .find(|(_, v)| *v == ViewId::Settings)
        .expect("Settings row")
        .0;
    state.handle_mouse(
        MouseEvent {
            kind: MouseEventKind::Down(MouseButton::Left),
            column: 4,
            row: settings_y,
            modifiers: KeyModifiers::NONE,
        },
        &hits,
    );
    assert_eq!(state.active_view, ViewId::Settings);

    // Left-clicking the composer box focuses Composer.
    let comp = hits.composer_area.expect("composer box rect");
    state.handle_mouse(
        MouseEvent {
            kind: MouseEventKind::Down(MouseButton::Left),
            column: comp.x + 2,
            row: comp.y + 1,
            modifiers: KeyModifiers::NONE,
        },
        &hits,
    );
    assert_eq!(state.focus, FocusPane::Composer);

    // When a modal is open, mouse clicks are ignored (fail closed).
    state.help_open = true;
    state.handle_mouse(
        MouseEvent {
            kind: MouseEventKind::Down(MouseButton::Left),
            column: 4,
            row: hits.rail_rows[0].0,
            modifiers: KeyModifiers::NONE,
        },
        &hits,
    );
    assert_eq!(state.active_view, ViewId::Settings);
}

#[test]
fn settings_toggle_rail_nav_vault_hl_and_ring_splash_work() {
    let mut state = make_state(ViewId::Settings);
    assert_eq!(state.theme.id, ThemeId::Dark);
    // Row 0: theme cycle
    let cmds = state.handle_key(key(KeyCode::Enter));
    assert_eq!(cmds, vec![ShellCommand::SetTheme(ThemeId::Light)]);
    assert_eq!(state.theme.id, ThemeId::Light);

    // Row 1: reduced_motion toggle
    state.handle_key(key(KeyCode::Down));
    assert!(!state.glyphs.reduced_motion);
    state.handle_key(key(KeyCode::Char(' ')));
    assert!(state.glyphs.reduced_motion);

    // Row 2: ascii_mode toggle
    state.handle_key(key(KeyCode::Down));
    assert!(state.glyphs.unicode);
    state.handle_key(key(KeyCode::Enter));
    assert!(!state.glyphs.unicode);

    // Row 3: bell_on_approval toggle
    state.handle_key(key(KeyCode::Down));
    assert!(!state.bell_on_approval);
    state.handle_key(key(KeyCode::Enter));
    assert!(state.bell_on_approval);

    // Row 4: dry_run toggle
    state.handle_key(key(KeyCode::Down));
    let cmds = state.handle_key(key(KeyCode::Enter));
    assert_eq!(cmds, vec![ShellCommand::SetDryRun(true)]);
    assert!(state.dry_run);

    // Rail keyboard nav
    state.active_view = ViewId::Cockpit;
    state.focus = FocusPane::Rail;
    state.handle_key(key(KeyCode::Down));
    assert_eq!(state.active_view, ViewId::Ring);
    state.handle_key(key(KeyCode::Enter));
    assert_eq!(state.focus, FocusPane::Main);

    // Vault h/l sub-tab switching
    state.active_view = ViewId::Vault;
    let first_tab = state.views.vault.sub_tab;
    state.handle_key(key(KeyCode::Char('l')));
    assert_ne!(state.views.vault.sub_tab, first_tab);
    state.handle_key(key(KeyCode::Char('h')));
    assert_eq!(state.views.vault.sub_tab, first_tab);

    // Real poll latency renders when present and Ring splash renders cleanly
    state.active_view = ViewId::Cockpit;
    state.last_poll_ms = Some(7);
    assert!(render_text(&state, 120, 36).contains("7ms"));
    state.active_view = ViewId::Ring;
    state.glyphs = sovereign::tui::shell::theme::GlyphSet::new(true, false);
    let splash = render_text(&state, 120, 36);
    assert!(splash.contains("No ring activity yet."), "{splash}");
    assert!(splash.contains('╭') && splash.contains('╯'), "{splash}");
}

#[test]
fn ring_page_up_down_home_end_and_scroll_wheel_work() {
    use crossterm::event::{MouseEvent, MouseEventKind};
    use sovereign::tui::shell::render::compute_hit_map;
    use ratatui::layout::Rect;

    let mut state = make_state(ViewId::Ring);
    for i in 0..30 {
        state.push_ring_item(ring_item(Some(i), "token", "msg", false));
    }
    state.handle_key(key(KeyCode::PageUp));
    assert_eq!(state.ring_scroll, 10);
    state.handle_key(key(KeyCode::PageDown));
    assert_eq!(state.ring_scroll, 0);
    state.handle_key(key(KeyCode::Home));
    assert_eq!(state.ring_scroll, 30);
    state.handle_key(key(KeyCode::End));
    assert_eq!(state.ring_scroll, 0);

    let hits = compute_hit_map(Rect::new(0, 0, 120, 36), &state);
    state.handle_mouse(
        MouseEvent {
            kind: MouseEventKind::ScrollUp,
            column: 50,
            row: 10,
            modifiers: KeyModifiers::NONE,
        },
        &hits,
    );
    assert_eq!(state.ring_scroll, 3);
    state.handle_mouse(
        MouseEvent {
            kind: MouseEventKind::ScrollDown,
            column: 50,
            row: 10,
            modifiers: KeyModifiers::NONE,
        },
        &hits,
    );
    assert_eq!(state.ring_scroll, 0);
}

#[test]
fn hit_map_boundary_sizes_inspector_click_and_ui_regressions() {
    use crossterm::event::{MouseButton, MouseEvent, MouseEventKind};
    use ratatui::layout::Rect;
    use sovereign::tui::shell::render::compute_hit_map;

    // 1. Exact rail hit-map agreement at flat/grouped boundaries & compact widths.
    for (w, h) in [(80, 24), (95, 30), (100, 24), (120, 32), (120, 33), (120, 40)] {
        let mut st = make_state(ViewId::Cockpit);
        happy_snapshot(&mut st);
        st.rail_visible = true;
        let area = Rect::new(0, 0, w, h);
        let lines = buffer_lines(&draw(&st, w, h));
        let hits = compute_hit_map(area, &st);
        if w < 96 {
            assert!(hits.rail_area.is_none(), "compact {w}x{h} has no rail");
        } else {
            for &(y, view) in &hits.rail_rows {
                let row_text = &lines[y as usize];
                assert!(
                    row_text.contains(view.label()),
                    "size {w}x{h} row {y} expected {:?}, got {row_text:?}",
                    view.label()
                );
            }
        }
    }

    // 2. Clicking Inspector pane focuses Inspector.
    let mut st = make_state(ViewId::Cockpit);
    st.rail_visible = true;
    st.inspector_visible = true;
    let hits = compute_hit_map(Rect::new(0, 0, 140, 40), &st);
    let insp = hits.inspector_area.expect("inspector rect");
    st.handle_mouse(
        MouseEvent {
            kind: MouseEventKind::Down(MouseButton::Left),
            column: insp.x + 2,
            row: insp.y + 2,
            modifiers: KeyModifiers::NONE,
        },
        &hits,
    );
    assert_eq!(st.focus, FocusPane::Inspector);

    // 3. Help modal fits all lines on 80x24 without clipping Quit.
    let mut help_st = make_state(ViewId::Cockpit);
    help_st.help_open = true;
    let help_text = render_text(&help_st, 80, 24);
    assert!(help_text.contains("Quit"), "Help modal clipped Quit at 80x24:\n{help_text}");

    // 4. Top chrome keeps VIOLATION visible even with a long Reconnecting reason.
    let mut danger_st = make_state(ViewId::Cockpit);
    danger_st.status.net_label = "VIOLATION".to_owned();
    danger_st.connection = ConnectionState::Reconnecting {
        attempt: 5,
        next_retry_ms: 8000,
        reason: "daemon unreachable over loopback tcp socket timeout".to_owned(),
    };
    let top_row = buffer_lines(&draw(&danger_st, 100, 30))[0].clone();
    assert!(
        top_row.contains("VIOLATION"),
        "top chrome dropped VIOLATION on overflow: {top_row:?}"
    );

    // 5. Status bar does NOT duplicate Ctrl+K when right-side keycaps are displayed.
    let mut wide_st = make_state(ViewId::Cockpit);
    happy_snapshot(&mut wide_st);
    let status_row = buffer_lines(&draw(&wide_st, 160, 40))[39].clone();
    assert!(status_row.contains("Palette"), "{status_row:?}");
    assert_eq!(
        status_row.matches("Ctrl+K").count(),
        1,
        "Ctrl+K duplicated in status bar: {status_row:?}"
    );

    // 6. Long composer command keeps cursor visible when moved to Home.
    let mut comp_st = make_state(ViewId::Cockpit);
    comp_st.focus = FocusPane::Composer;
    comp_st.composer = format!(
        "PREFIX_VISIBLE_{}",
        "z".repeat(120)
    );
    comp_st.composer_cursor = 0;
    let comp_text = render_text(&comp_st, 100, 32);
    assert!(
        comp_text.contains("_PREFIX_VISIBLE_"),
        "cursor at Home scrolled off-screen in composer:\n{comp_text}"
    );
}

#[test]
fn cockpit_120x30_shows_quick_launch_without_clipping_and_keeps_lush_sizes() {
    // Standard 120x30 terminal: Quick Launch footer and KPI cards fit without clipping.
    let mut st = make_state(ViewId::Cockpit);
    happy_snapshot(&mut st);
    st.rail_visible = true;
    let text_30 = render_text(&st, 120, 30);
    assert!(text_30.contains("MODEL & VRAM"), "{text_30}");
    assert!(text_30.contains("RUNTIME & GPU"), "{text_30}");
    assert!(text_30.contains("SECURITY & ENVIRONMENT"), "{text_30}");
    assert!(text_30.contains("start task"), "Quick Launch clipped at 120x30:\n{text_30}");
    assert!(text_30.contains("refresh"), "Quick Launch refresh clipped at 120x30:\n{text_30}");

    // Even with policy violation + dry-run banner rows at 120x30, footer stays visible.
    let mut busy_30 = st.clone();
    busy_30.status.policy_violation = Some("rule-1".to_owned());
    busy_30.dry_run = true;
    let busy_text = render_text(&busy_30, 120, 30);
    assert!(busy_text.contains("start task"), "Quick Launch clipped with policy/dry-run:\n{busy_text}");
    assert!(busy_text.contains("rule-1"), "{busy_text}");

    // With Inspector open at 120x30, narrow main skips tall 2-row KPI cards and uses compact Quick Launch so footer fits.
    let mut insp_30 = st.clone();
    insp_30.inspector_visible = true;
    let insp_text = render_text(&insp_30, 120, 30);
    assert!(
        insp_text.contains(": task") && insp_text.contains("r refresh"),
        "Quick Launch clipped with inspector at 120x30:\n{insp_text}"
    );

    // With Reconnecting banner at 120x30, footer still fits.
    let mut recon_30 = st.clone();
    recon_30.connection = ConnectionState::Reconnecting {
        attempt: 2,
        next_retry_ms: 1000,
        reason: "link lost".to_owned(),
    };
    let recon_text = render_text(&recon_30, 120, 30);
    assert!(recon_text.contains("start task"), "Quick Launch clipped while reconnecting:\n{recon_text}");

    // 120x36 stays full and lush.
    let text_36 = render_text(&st, 120, 36);
    assert!(text_36.contains("SOVEREIGN LOCAL MISSION CONTROL"), "{text_36}");
    assert!(text_36.contains("MODEL & VRAM"), "{text_36}");
    assert!(text_36.contains("start task"), "{text_36}");

    // 180x50 renders the centered block wordmark with clean 4-col G glyph.
    let lines_50 = buffer_lines(&draw(&st, 180, 50));
    let wm_row1 = lines_50
        .iter()
        .find(|l| l.contains("█▀▄▀█"))
        .expect("block wordmark row 1");
    let wm_row2 = lines_50
        .iter()
        .find(|l| l.contains("█ ▀ █"))
        .expect("block wordmark row 2");
    assert!(wm_row1.contains("█▀▀▀"), "expected refined G top bar:\n{wm_row1}");
    assert!(wm_row2.contains("█▄██"), "expected refined G bottom hook:\n{wm_row2}");
    // Main area starts at x = 23 (rail 22 + rule 1) + pad_x 2 = 25; centered art adds > 40 spaces.
    let art_col = wm_row1.find("█▀▄▀█").expect("wordmark col");
    let art_col_chars = wm_row1[..art_col].chars().count();
    assert!(
        art_col_chars >= 60,
        "expected wordmark centered in 180x50 main pane, got col {art_col_chars}: {wm_row1:?}"
    );

    // ASCII fallback at 180x50 stays strictly ASCII.
    let mut ascii_st = make_state_with(
        ShellOptions::default(),
        ColorMode::TrueColor,
        false,
        ViewId::Cockpit,
    );
    happy_snapshot(&mut ascii_st);
    let ascii_text = render_text(&ascii_st, 180, 50);
    assert!(ascii_text.is_ascii(), "non-ASCII leaked at 180x50:\n{ascii_text}");
}

#[test]
fn modals_use_rounded_borders_in_unicode_and_ascii_in_ascii_mode() {
    for setup in ["help", "palette", "dive"] {
        let mut st = make_state(ViewId::Cockpit);
        happy_snapshot(&mut st);
        match setup {
            "help" => st.help_open = true,
            "palette" => {
                st.palette = CommandPaletteState::with_default_items();
                st.palette.open = true;
            }
            "dive" => st.dive_hud_open = true,
            _ => unreachable!(),
        }
        let text = render_text(&st, 120, 36);
        assert!(text.contains('╭') && text.contains('╯'), "{setup} missing rounded corners:\n{text}");
        for corner in ['\u{250C}', '\u{2510}', '\u{2514}', '\u{2518}'] {
            assert!(!text.contains(corner), "{setup} has square corner {corner:?}:\n{text}");
        }
    }

    let mut ascii_help = make_state_with(
        ShellOptions::default(),
        ColorMode::TrueColor,
        false,
        ViewId::Cockpit,
    );
    ascii_help.help_open = true;
    let ascii_text = render_text(&ascii_help, 120, 36);
    assert!(ascii_text.is_ascii(), "non-ASCII leaked in ASCII help modal:\n{ascii_text}");
    assert!(ascii_text.contains('+'), "expected ASCII modal corner:\n{ascii_text}");
}

#[test]
fn settings_indicates_saved_vs_session_persistence() {
    let st = make_state(ViewId::Settings);
    let lines = buffer_lines(&draw(&st, 120, 36));
    let theme_row = lines.iter().find(|l| l.contains("theme")).expect("theme row");
    assert!(theme_row.contains("(saved)"), "theme must indicate (saved): {theme_row:?}");
    for key in ["reduced_motion", "ascii_mode", "bell_on_approval", "dry_run_default"] {
        let row = lines.iter().find(|l| l.contains(key)).expect(key);
        assert!(row.contains("(session)"), "{key} must indicate (session): {row:?}");
    }
}

#[test]
fn rail_hit_map_matches_rendered_rows_at_120x30() {
    use ratatui::layout::Rect;
    use sovereign::tui::shell::render::compute_hit_map;

    let mut st = make_state(ViewId::Cockpit);
    happy_snapshot(&mut st);
    st.rail_visible = true;
    let area = Rect::new(0, 0, 120, 30);
    let lines = buffer_lines(&draw(&st, area.width, area.height));
    let hits = compute_hit_map(area, &st);
    assert!(!hits.rail_rows.is_empty());
    for &(y, view) in &hits.rail_rows {
        let row_text = &lines[y as usize];
        assert!(
            row_text.contains(view.label()),
            "120x30 row {y} expected {:?}, got {row_text:?}",
            view.label()
        );
    }
}

#[test]
fn cockpit_stress_keeps_quick_launch_and_danger_flags_visible() {
    let mut base = make_state(ViewId::Cockpit);
    happy_snapshot(&mut base);
    base.rail_visible = true;

    // 1. 120x30 with banner + policy_violation + dry_run all active.
    let mut s1 = base.clone();
    s1.set_banner("Heads up banner", false);
    s1.status.policy_violation = Some("rule-1".to_owned());
    s1.dry_run = true;
    let t1 = render_text(&s1, 120, 30);
    assert!(t1.contains("start task"), "Quick Launch clipped with banner+policy+dry_run at 120x30:\n{t1}");
    assert!(t1.contains("rule-1"), "policy missing at 120x30:\n{t1}");

    // 2. 120x30 with Inspector open + policy_violation + dry_run (uses compact Quick Launch label).
    let mut s2 = base.clone();
    s2.inspector_visible = true;
    s2.status.policy_violation = Some("rule-2".to_owned());
    s2.dry_run = true;
    let t2 = render_text(&s2, 120, 30);
    assert!(
        t2.contains(": task") && t2.contains("r refresh"),
        "Quick Launch clipped with inspector+policy+dry_run at 120x30:\n{t2}"
    );
    let hero_line = buffer_lines(&draw(&s2, 120, 30))
        .into_iter()
        .find(|l| l.contains("connected · air-gapped"))
        .expect("hero line");
    assert!(!hero_line.contains("(0 str"), "hero clipped mid-word: {hero_line:?}");

    // 3. 120x30 with Inspector open + Reconnecting (long reason).
    let mut s3 = base.clone();
    s3.inspector_visible = true;
    s3.connection = ConnectionState::Reconnecting {
        attempt: 4,
        next_retry_ms: 4000,
        reason: "loopback daemon connection reset by peer while streaming".to_owned(),
    };
    let t3 = render_text(&s3, 120, 30);
    assert!(
        t3.contains(": task") && t3.contains("r refresh"),
        "Quick Launch clipped with inspector+reconnecting at 120x30:\n{t3}"
    );

    // 4. 120x30 with long model, long base_url, AUDIT TAMPERED, VIOLATION, Reconnecting, policy, dry_run.
    let mut s4 = base.clone();
    s4.status.model_resident = Some("qwen2.5-coder-32b-instruct-q4_k_m-very-long-local-quant-tag-2026".to_owned());
    s4.base_url = Some("http://127.0.0.1:8787/api/v1/sovereign/extremely/long/loopback/endpoint/path/for/stress".to_owned());
    s4.status.net_label = "VIOLATION".to_owned();
    s4.status.audit_tampered = true;
    s4.status.audit_ok = false;
    s4.status.policy_violation = Some("policy-rule-overflow-check-very-long-diagnostic-message-exceeding-one-line-width".to_owned());
    s4.dry_run = true;
    s4.connection = ConnectionState::Reconnecting {
        attempt: 9,
        next_retry_ms: 9000,
        reason: "daemon unreachable over loopback tcp socket timeout during health check".to_owned(),
    };
    let t4 = render_text(&s4, 120, 30);
    assert!(t4.contains("start task"), "Quick Launch clipped on full stress at 120x30:\n{t4}");
    assert!(t4.contains("AUDIT TAMPERED"), "AUDIT TAMPERED lost on stress at 120x30:\n{t4}");
    assert!(t4.contains("VIOLATION"), "VIOLATION lost on stress at 120x30:\n{t4}");

    // 5. 120x36 with policy_violation + dry_run stays visible.
    let mut s5 = base.clone();
    s5.status.policy_violation = Some("rule-36".to_owned());
    s5.dry_run = true;
    let t5 = render_text(&s5, 120, 36);
    assert!(t5.contains("start task"), "Quick Launch clipped with policy+dry_run at 120x36:\n{t5}");
}

#[test]
fn settings_filter_matches_persistence_scope_labels() {
    let mut st = make_state(ViewId::Settings);
    st.filter_query = "saved".to_owned();
    let saved_text = render_text(&st, 120, 36);
    assert!(saved_text.contains("theme"), "filtering 'saved' should match theme:\n{saved_text}");
    assert!(!saved_text.contains("ascii_mode"), "filtering 'saved' should exclude ascii_mode:\n{saved_text}");

    st.filter_query = "session".to_owned();
    let session_text = render_text(&st, 120, 36);
    assert!(session_text.contains("reduced_motion"), "filtering 'session' should match reduced_motion:\n{session_text}");
    assert!(session_text.contains("ascii_mode"), "filtering 'session' should match ascii_mode:\n{session_text}");
    assert!(!session_text.contains("theme"), "filtering 'session' should exclude theme:\n{session_text}");
}

#[test]
fn compact_brand_does_not_wrap_on_narrow_main_pane() {
    let mut st = make_state(ViewId::Cockpit);
    happy_snapshot(&mut st);
    st.rail_visible = true;
    st.inspector_visible = true;
    // 100x30 -> body 100 -> main = 100 - 22 - 1 - 38 - 1 = 38, padded width = 34 (< 50).
    let text = render_text(&st, 100, 30);
    assert!(text.contains("MAOS SOVEREIGN"), "brand missing on narrow main pane:\n{text}");
    assert!(!text.contains("MISSION\n"), "brand subtitle wrapped on narrow main pane:\n{text}");
    let lines = buffer_lines(&draw(&st, 100, 30));
    let brand_idx = lines
        .iter()
        .position(|l| l.contains("MAOS SOVEREIGN"))
        .expect("brand row");
    assert!(
        !lines[brand_idx + 1].contains("MISSION"),
        "brand wrapped onto next line:\n{}\n{}",
        lines[brand_idx],
        lines[brand_idx + 1]
    );
}

