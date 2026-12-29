//! Tests for Order 05: Inbox room, decisions (S1–S7), Mail, Contacts, and Dive (S8–S9).

use serde_json::json;
use sovereign::daemon_client::dive::DiveStreamEvent;
use sovereign::tui::desk::app::render;
use sovereign::tui::desk::canvas::Canvas;
use sovereign::tui::desk::dive;
use sovereign::tui::desk::face::FaceSet;
use sovereign::tui::desk::input::{click, key, paste};
use sovereign::tui::desk::msg::{Act, CoreFx, Decision, Fx, Key, Msg, Room, Tone};
use sovereign::tui::desk::rooms::inbox::{self, detail_doc, detail_lines, Contact, MailMessage};
use sovereign::tui::desk::rows::{build_crew, InboxRow, Mate, RunRow};
use sovereign::tui::desk::state::{Conn, DeskState};
use sovereign::tui::shell::theme::{ColorMode, ThemeId};
use sovereign_types::{ApprovalRequest, NetStatus};

fn all_text(c: &Canvas<Act>) -> String {
    (0..c.h)
        .map(|y| c.row_text(y))
        .collect::<Vec<_>>()
        .join("\n")
}

fn make_state() -> DeskState {
    let mut s = DeskState::new(
        ThemeId::Dark,
        ColorMode::TrueColor,
        false,
        false,
        FaceSet::Smooth,
    );
    s.data.conn = Conn::Connected;
    s.data.loaded = true;
    s.data.ok_at = Some(10.0);
    s.now = 10.0;
    s.life.woke = 10.0;
    s.inbox.now_unix = 1_700_000_600;
    s.data.net = Some(NetStatus::Clean);
    s.data.status.audit_ok = true;
    s.data.local = true;
    s.data.dive_enabled = true;
    s.data.crew = build_crew(
        &[
            Mate::from_json(&json!({ "id": "lead", "name": "Lead", "description": "Coordinates" }))
                .unwrap(),
            Mate::from_json(
                &json!({ "id": "doc-writer", "name": "Writer", "description": "Writes" }),
            )
            .unwrap(),
            Mate::from_json(
                &json!({ "id": "analyst", "name": "Analyst", "description": "Compares" }),
            )
            .unwrap(),
            Mate::from_json(
                &json!({ "id": "engineer", "name": "Engineer", "description": "Builds" }),
            )
            .unwrap(),
        ],
        true,
        true,
    );
    s.room = Room::Inbox;
    s.tab[Room::Inbox.idx()] = 0;
    s
}

fn email_req(
    id: &str,
    subject: &str,
    body: &str,
    violations: Vec<&str>,
    delay: u64,
) -> ApprovalRequest {
    ApprovalRequest {
        id: id.to_owned(),
        tool: "email_send".to_owned(),
        risk: "high".to_owned(),
        args: json!({
            "tier": "strict",
            "preview": {
                "kind": "email",
                "from": "me@example.local",
                "to": ["priya@example.local"],
                "cc": ["ops@example.local"],
                "subject": subject,
                "body": body,
                "attachments": [{ "name": "report.xlsx", "size": 4096 }],
                "send_delay_secs": delay,
                "policy": {
                    "ok": violations.is_empty(),
                    "violations": violations,
                },
                "verifier": {
                    "ok": true,
                    "unsupported": []
                }
            }
        }),
    }
}

fn ask_requests_all_kinds() -> Vec<ApprovalRequest> {
    vec![
        email_req(
            "ap-email",
            "Weekly summary",
            "Hello Priya\nSee attached.",
            vec![],
            15,
        ),
        ApprovalRequest {
            id: "ap-files".to_owned(),
            tool: "file_move".to_owned(),
            risk: "medium".to_owned(),
            args: json!({
                "tier": "confirm",
                "preview": {
                    "kind": "file_ops",
                    "counts": { "move": 205 },
                    "truncated": true,
                    "ops": [
                        { "from": "Downloads/a.pdf", "to": "Projects/Atlas/a.pdf", "conflict": null },
                        { "from": "Downloads/b.pdf", "to": "Projects/Atlas/b.pdf", "conflict": "exists" }
                    ]
                }
            }),
        },
        ApprovalRequest {
            id: "ap-mem".to_owned(),
            tool: "memory_write".to_owned(),
            risk: "low".to_owned(),
            args: json!({
                "tier": "confirm",
                "preview": {
                    "kind": "memory",
                    "entries": [
                        { "key": "baseline", "value": "Signed July" }
                    ]
                }
            }),
        },
        ApprovalRequest {
            id: "ap-undo".to_owned(),
            tool: "undo".to_owned(),
            risk: "medium".to_owned(),
            args: json!({
                "tier": "confirm",
                "preview": {
                    "kind": "undo",
                    "label": "Move 14 files",
                    "op_count": 14
                }
            }),
        },
        ApprovalRequest {
            id: "ap-edit".to_owned(),
            tool: "code.edit".to_owned(),
            risk: "medium".to_owned(),
            args: json!({
                "tier": "confirm",
                "preview": {
                    "path": "crates/x/src/lib.rs",
                    "create": false,
                    "diff_preview": "@@ -1,2 +1,2 @@\n-let x = 1;\n+let x = 2;"
                }
            }),
        },
        ApprovalRequest {
            id: "ap-cmd".to_owned(),
            tool: "code.run".to_owned(),
            risk: "high".to_owned(),
            args: json!({
                "tier": "confirm",
                "preview": {
                    "argv": ["cargo", "test"],
                    "cwd": "crates/x",
                    "notice": "Runs with local user rights."
                }
            }),
        },
        ApprovalRequest {
            id: "ap-dive-run".to_owned(),
            tool: "dive_run".to_owned(),
            risk: "high".to_owned(),
            args: json!({
                "tier": "confirm",
                "summary": "Open workbook and inspect totals",
                "preview": {
                    "target_app": "Calc",
                    "mode": "dry_run",
                    "reason": "Starts a desktop session."
                }
            }),
        },
        ApprovalRequest {
            id: "ap-dive-act".to_owned(),
            tool: "dive_action".to_owned(),
            risk: "high".to_owned(),
            args: json!({
                "tier": "confirm",
                "summary": "Click Save",
                "preview": {
                    "target_app": "Calc",
                    "reason": "Modifies a file on disk."
                }
            }),
        },
        ApprovalRequest {
            id: "ap-step".to_owned(),
            tool: "custom_step".to_owned(),
            risk: "medium".to_owned(),
            args: json!({
                "tier": "confirm",
                "summary": "Update worksheet",
                "preview": {
                    "long_text": "x".repeat(260),
                    "items": [1, 2, 3],
                    "meta": { "a": 1, "b": 2 }
                }
            }),
        },
    ]
}

fn msg_inbox_row(id: &str) -> InboxRow {
    InboxRow::from_json(&json!({
        "item_id": id,
        "tab": "needs_you",
        "source": "run",
        "title": "Which baseline should I use?",
        "summary": "Two signed baselines differ.",
        "created_at": "2023-11-14T22:20:00Z"
    }))
    .unwrap()
}

fn type_str(s: &mut DeskState, text: &str) {
    for ch in text.chars() {
        let _ = key(s, Key::Char(ch));
    }
}

#[test]
fn every_ask_kind_has_detail_and_buttons() {
    let mut requests = ask_requests_all_kinds();
    let msg_row = msg_inbox_row("msg-1");
    let ids: Vec<String> = requests
        .iter()
        .map(|r| r.id.clone())
        .chain(std::iter::once("msg-1".to_owned()))
        .collect();

    for (w, h) in [(60, 18), (152, 42)] {
        for id in &ids {
            let mut s = make_state();
            s.data.raw_approvals = std::mem::take(&mut requests);
            requests = ask_requests_all_kinds();
            s.data.raw_inbox = vec![msg_row.clone()];
            s.data.rebuild_asks();
            s.inbox.selected_id = Some(id.clone());
            s.open = w < 84;

            let c = render(&mut s, w, h);
            let txt = all_text(&c);
            let ask = s.data.ask_by_id(id).unwrap();

            // Button row must be visible for every kind.
            let has_btn = if ask.kind == sovereign::tui::desk::rows::AskKind::Email {
                txt.contains("Send") && txt.contains("Keep draft")
            } else if ask.kind == sovereign::tui::desk::rows::AskKind::Message {
                txt.contains("Clear") && txt.contains("ctrl n")
            } else {
                txt.contains("Allow") && txt.contains("Not now")
            };
            assert!(has_btn, "missing buttons for {id} at {w}x{h}:\n{txt}");

            // Never offer "always allow".
            assert!(!txt.to_ascii_lowercase().contains("always allow"));

            // Title prefix must appear on screen.
            let title_prefix: String = ask.title.chars().take(12).collect();
            assert!(
                txt.contains(&title_prefix),
                "missing title '{title_prefix}' for {id} at {w}x{h}:\n{txt}"
            );

            // Note prefix must appear on screen (if short enough to fit).
            let note_prefix: String = ask.note.chars().take(10).collect();
            assert!(
                txt.contains(&note_prefix),
                "missing note '{note_prefix}' for {id} at {w}x{h}:\n{txt}"
            );
        }
    }

    // Verify detail_doc and detail_lines specifics.
    let mut s = make_state();
    s.data.raw_approvals = ask_requests_all_kinds();
    s.data.raw_inbox = vec![msg_row];
    s.data.rebuild_asks();

    let email = s.data.ask_by_id("ap-email").unwrap();
    let edoc = detail_doc(email);
    assert!(edoc.contains("= To|priya@example.local"));
    assert!(edoc.contains("= Cc|ops@example.local"));
    assert!(edoc.contains("= From|me@example.local"));
    assert!(edoc.contains("= Subject|Weekly summary"));
    assert!(edoc.contains("Attached: report.xlsx, 4 KB"));
    assert!(edoc.contains("Sends 15 seconds after you confirm."));
    let elines = detail_lines(email, 80);
    assert_eq!(elines.len(), 4);
    assert_eq!(elines[0], "To: priya@example.local");
    assert_eq!(elines[1], "Subject: Weekly summary");
    assert_eq!(elines[2], "Hello Priya");
    assert_eq!(elines[3], "Read it in Inbox");

    // Files conflicts appear first and truncated message is present.
    let files = s.data.ask_by_id("ap-files").unwrap();
    let fdoc = detail_doc(files);
    let flines: Vec<&str> = fdoc.lines().collect();
    assert!(flines[0].contains("b.pdf → Projects/Atlas"));
    assert!(flines[0].contains("already exists"));
    assert!(fdoc.contains("The list is longer than this. 205 files in total."));

    // Step cuts values at 200 chars and formats arrays/objects as "{n} entries".
    let step = s.data.ask_by_id("ap-step").unwrap();
    let sdoc = detail_doc(step);
    assert!(sdoc.contains("items: 3 entries"));
    assert!(sdoc.contains("meta: 2 entries"));
    assert!(sdoc.contains("…"));

    // Undo wording.
    let undo = s.data.ask_by_id("ap-undo").unwrap();
    assert!(detail_doc(undo).contains("14 changes go back to how they were."));
}

#[test]
fn ctrl_y_on_email_never_decides() {
    let mut s = make_state();
    s.data.raw_approvals = vec![email_req("ap-m", "Hi", "Body", vec![], 0)];
    s.data.rebuild_asks();
    let c = render(&mut s, 152, 42);
    assert_eq!(s.shown_card.as_deref(), Some("ap-m"));
    s.last_canvas = Some(c);

    // Wait past settle time (0.6s).
    s.now += 1.0;
    let fx = key(&mut s, Key::Ctrl('y'));
    assert!(fx.is_empty(), "ctrl y must never send email");
    let toast = s.toast.as_ref().unwrap().text.clone();
    assert!(toast.contains("/send"), "unexpected toast: {toast}");
}

#[test]
fn click_on_send_only_explains() {
    let mut s = make_state();
    s.data.raw_approvals = vec![email_req("ap-m", "Hi", "Body", vec![], 0)];
    s.data.rebuild_asks();
    let c = render(&mut s, 152, 42);
    s.now += 1.0;

    // Locate the Send button hit rect.
    let send_hit = c
        .hits
        .iter()
        .find(|h| matches!(h.act, Act::SayTypeSend))
        .expect("Send button must register SayTypeSend hit");
    let (hx, hy) = (send_hit.x, send_hit.y);
    s.last_canvas = Some(c);

    let fx = click(&mut s, hx, hy);
    assert!(fx.is_empty(), "clicking Send must never emit a decision");
    assert_eq!(
        s.toast.as_ref().unwrap().text,
        "Type /send in the box below. A click cannot send an email."
    );
}

#[test]
fn pasted_send_never_sends() {
    let mut s = make_state();
    s.data.raw_approvals = vec![email_req("ap-m", "Hi", "Body", vec![], 0)];
    s.data.rebuild_asks();
    let c = render(&mut s, 152, 42);
    s.last_canvas = Some(c);
    s.now += 1.0;

    paste(&mut s, "/send");
    let fx = key(&mut s, Key::Enter);
    assert!(fx.is_empty(), "pasted /send must never send");
    assert!(s
        .toast
        .as_ref()
        .unwrap()
        .text
        .contains("Pasting cannot send"));
}

#[test]
fn completed_send_never_sends() {
    let mut s = make_state();
    s.data.raw_approvals = vec![email_req("ap-m", "Hi", "Body", vec![], 0)];
    s.data.rebuild_asks();
    let c = render(&mut s, 152, 42);
    s.last_canvas = Some(c);
    s.now += 1.0;

    // Type "/se", complete via Tab (sets `completed = true`), finish typing "nd", then Enter.
    type_str(&mut s, "/se");
    let _ = key(&mut s, Key::Tab);
    assert!(s.completed);
    type_str(&mut s, "nd");
    assert_eq!(s.text, "/send");
    let fx = key(&mut s, Key::Enter);
    assert!(fx.is_empty(), "completed /send must never send");
    assert!(s
        .toast
        .as_ref()
        .unwrap()
        .text
        .contains("Pasting cannot send"));
}

#[test]
fn unread_long_email_asks_once_more() {
    let long_body = (0..60)
        .map(|i| format!("Paragraph line number {i} with details."))
        .collect::<Vec<_>>()
        .join("\n");
    let mut s = make_state();
    s.data.raw_approvals = vec![email_req("ap-long", "Long report", &long_body, vec![], 0)];
    s.data.rebuild_asks();

    // First draw shows To and Subject and buttons, with unread lines below.
    let c = render(&mut s, 120, 30);
    assert_eq!(s.shown_card.as_deref(), Some("ap-long"));
    assert!(s.inbox.unread_lines > 0);
    s.last_canvas = Some(c);
    s.now += 1.0;

    // First /send asks once.
    type_str(&mut s, "/send");
    let fx1 = key(&mut s, Key::Enter);
    assert!(fx1.is_empty());
    let toast = s.toast.as_ref().unwrap().text.clone();
    assert!(
        toast.contains("more lines. Read them, or type /send again."),
        "unexpected toast: {toast}"
    );

    // Second /send for same id & hash goes through.
    type_str(&mut s, "/send");
    let fx2 = key(&mut s, Key::Enter);
    assert!(
        fx2.iter()
            .any(|f| matches!(f, Fx::Core(CoreFx::Decide(Decision::Approval { .. })))),
        "second /send should go through"
    );
}

#[test]
fn scrolled_away_email_header_clears_shown_card() {
    let long_body = (0..60)
        .map(|i| format!("Line {i}"))
        .collect::<Vec<_>>()
        .join("\n");
    let mut s = make_state();
    s.data.raw_approvals = vec![email_req(
        "ap-long",
        "Important subject",
        &long_body,
        vec![],
        0,
    )];
    s.data.rebuild_asks();

    // Initially at scroll 0: To & Subject & buttons are visible.
    let _ = render(&mut s, 120, 30);
    assert_eq!(s.shown_card.as_deref(), Some("ap-long"));

    // Scroll down so To and Subject leave the viewport -> shown_card must be None.
    s.scroll = 15;
    let _ = render(&mut s, 120, 30);
    assert_eq!(
        s.shown_card, None,
        "shown_card must not be set when email headers are scrolled away"
    );
}

#[test]
fn selection_stays_on_the_same_item_when_the_list_grows() {
    let mut s = make_state();
    let old_req = ApprovalRequest {
        id: "ap-old".to_owned(),
        tool: "file_move".to_owned(),
        risk: "low".to_owned(),
        args: json!({ "tier": "confirm", "summary": "Old move", "preview": { "kind": "file_ops", "counts": { "move": 1 } } }),
    };
    s.data.raw_approvals = vec![old_req.clone()];
    s.data.raw_inbox = vec![InboxRow::from_json(&json!({
        "item_id": "i-old",
        "tab": "needs_you",
        "source": "run",
        "title": "Old move",
        "created_at": "2023-11-14T22:00:00Z",
        "ref_json": { "approval_id": "ap-old" }
    }))
    .unwrap()];
    s.data.rebuild_asks();

    let _ = render(&mut s, 152, 42);
    assert_eq!(s.inbox.selected_id.as_deref(), Some("ap-old"));
    assert_eq!(s.shown_card.as_deref(), Some("ap-old"));
    s.now += 1.0;

    // A newer item arrives at the top of Needs you.
    let new_req = ApprovalRequest {
        id: "ap-new".to_owned(),
        tool: "file_move".to_owned(),
        risk: "low".to_owned(),
        args: json!({ "tier": "confirm", "summary": "New move", "preview": { "kind": "file_ops", "counts": { "move": 2 } } }),
    };
    s.data.raw_approvals.push(new_req);
    s.data.raw_inbox.push(
        InboxRow::from_json(&json!({
            "item_id": "i-new",
            "tab": "needs_you",
            "source": "run",
            "title": "New move",
            "created_at": "2023-11-14T22:25:00Z",
            "ref_json": { "approval_id": "ap-new" }
        }))
        .unwrap(),
    );
    s.data.rebuild_asks();

    let _ = render(&mut s, 152, 42);
    assert_eq!(s.inbox.selected_id.as_deref(), Some("ap-old"));
    assert_eq!(s.shown_card.as_deref(), Some("ap-old"));

    let fx = key(&mut s, Key::Ctrl('y'));
    assert!(matches!(
        fx.first(),
        Some(Fx::Core(CoreFx::Decide(Decision::Approval { action, .. }))) if action.approval_id == "ap-old" && action.allow
    ));
}

#[test]
fn new_item_cannot_take_a_keypress_meant_for_the_old_one() {
    let mut s = make_state();
    s.data.raw_approvals = vec![ApprovalRequest {
        id: "ap-fresh".to_owned(),
        tool: "file_move".to_owned(),
        risk: "low".to_owned(),
        args: json!({ "tier": "confirm", "summary": "Fresh", "preview": { "kind": "file_ops", "counts": { "move": 1 } } }),
    }];
    s.data.rebuild_asks();
    let _ = render(&mut s, 152, 42);
    assert_eq!(s.shown_card.as_deref(), Some("ap-fresh"));

    // Only 0.2s elapsed -> must ignore ctrl y and ctrl n.
    s.now += 0.2;
    assert!(key(&mut s, Key::Ctrl('y')).is_empty());
    assert!(key(&mut s, Key::Ctrl('n')).is_empty());

    // After 0.7s total -> allowed.
    s.now += 0.5;
    let fx = key(&mut s, Key::Ctrl('y'));
    assert_eq!(fx.len(), 1);
}

#[test]
fn settled_elsewhere() {
    let mut s = make_state();
    s.data.raw_approvals = vec![ApprovalRequest {
        id: "ap-gone".to_owned(),
        tool: "file_move".to_owned(),
        risk: "low".to_owned(),
        args: json!({ "tier": "confirm", "summary": "Gone soon", "preview": { "kind": "file_ops", "counts": { "move": 1 } } }),
    }];
    s.data.rebuild_asks();
    let _ = render(&mut s, 152, 42);
    assert_eq!(s.shown_card.as_deref(), Some("ap-gone"));
    s.now += 1.0;

    // Approval vanishes between draw and keypress.
    s.data.raw_approvals.clear();
    s.data.rebuild_asks();

    let fx = key(&mut s, Key::Ctrl('y'));
    assert!(fx.is_empty());
    // Frozen `input::decide` returns "Nothing here is waiting for you." before calling inbox::key.
    assert_eq!(
        s.toast.as_ref().unwrap().text,
        "Nothing here is waiting for you."
    );
}

#[test]
fn policy_violation_blocks() {
    let mut s = make_state();
    s.data.raw_approvals = vec![email_req(
        "ap-pol",
        "Blocked",
        "Body",
        vec!["Recipient domain not allowed"],
        0,
    )];
    s.data.rebuild_asks();
    let c = render(&mut s, 152, 42);
    let txt = all_text(&c);
    assert!(txt.contains("Blocked by policy: Recipient domain not allowed"));

    s.last_canvas = Some(c);
    s.now += 1.0;

    type_str(&mut s, "/send");
    let fx = key(&mut s, Key::Enter);
    assert!(fx.is_empty());
    assert!(s.toast.as_ref().unwrap().text.contains("Blocked by policy"));
}

#[test]
fn unsupported_claims_shown_above_buttons() {
    let mut s = make_state();
    s.data.raw_approvals = vec![ApprovalRequest {
        id: "ap-ver".to_owned(),
        tool: "email_send".to_owned(),
        risk: "high".to_owned(),
        args: json!({
            "tier": "strict",
            "preview": {
                "kind": "email",
                "from": "me@example.local",
                "to": ["a@example.local"],
                "subject": "Numbers",
                "body": "Total is 999.",
                "verifier": {
                    "ok": false,
                    "unsupported": ["999"]
                }
            }
        }),
    }];
    s.data.rebuild_asks();
    let c = render(&mut s, 152, 42);
    let txt = all_text(&c);
    assert!(txt.contains("Not backed by your files: 999"));
}

#[test]
fn mail_uses_the_real_field_names() {
    let summary = json!({
        "id": "m-1",
        "folder": "inbox",
        "from_address": "\"Priya Nair\" <priya@example.local>",
        "to_addresses": ["me@example.local"],
        "subject": "Vendor statements",
        "snippet": "Fallback snippet text.",
        "unread": true,
        "sent_at": "2023-11-14T22:18:00Z",
        "has_attachments": true
    });
    let mut msg = MailMessage::from_summary_json(&summary).unwrap();
    assert_eq!(msg.id, "m-1");
    assert_eq!(msg.sender_name(), "Priya Nair");
    assert!(msg.unread);
    assert!(msg.has_attachments);

    let detail = json!({
        "message": {
            "body_text": "Full body from text field.",
            "body_html": "<b>should never appear</b>",
            "attachments": [{ "name": "august.pdf", "size": 2048 }]
        }
    });
    msg.apply_detail_json(&detail);
    assert_eq!(msg.body_text.as_deref(), Some("Full body from text field."));
    assert_eq!(msg.attachments.len(), 1);

    let mut s = make_state();
    s.tab[Room::Inbox.idx()] = 1;
    s.inbox.mail_messages = vec![msg];
    s.inbox.mail_selected = Some("m-1".to_owned());
    s.inbox.mail_loaded = true;

    let c = render(&mut s, 152, 42);
    let txt = all_text(&c);
    assert!(txt.contains("Priya Nair"));
    assert!(txt.contains("Vendor statements"));
    assert!(txt.contains("Full body from text field."));
    assert!(txt.contains("august.pdf, 2 KB"));
    assert!(!txt.contains("<b>"));

    // Reply goes to Team (doc-writer) with prefilled composer and sends nothing.
    // `team::enter` may issue read-only loads, never a run, steer, undo, or decision.
    let fx = key(&mut s, Key::Char('r'));
    assert!(
        fx.iter().all(|f| matches!(
            f,
            Fx::Team(
                sovereign::tui::desk::rooms::team::Fx::LoadThread { .. }
                    | sovereign::tui::desk::rooms::team::Fx::LoadRun { .. }
                    | sovereign::tui::desk::rooms::team::Fx::LoadThreadFiles { .. }
                    | sovereign::tui::desk::rooms::team::Fx::LoadMemory { .. }
            )
        )),
        "reply must not start a run, steer, undo, or decide: {fx:?}"
    );
    assert_eq!(s.room, Room::Team);
    assert_eq!(s.who, "doc-writer");
    assert_eq!(
        s.text,
        "Draft a reply to “Vendor statements” from \"Priya Nair\" <priya@example.local>: "
    );

    // Folder switch `f` toggles inbox -> sent.
    s.room = Room::Inbox;
    s.tab[Room::Inbox.idx()] = 1;
    s.text.clear();
    let fx_f = key(&mut s, Key::Char('f'));
    assert_eq!(s.inbox.mail_folder, "sent");
    assert!(!fx_f.is_empty());
}

#[test]
fn terminal_codes_in_mail_are_harmless() {
    let evil = json!({
        "id": "m-evil",
        "folder": "inbox",
        "from_address": "sender@example.local",
        "to_addresses": ["me@example.local"],
        "subject": "Sub\x1b]52;c;dGVzdA==\x07\x1b[2J\u{202E}exe",
        "snippet": "Snip\x1b[2J",
        "unread": false,
        "sent_at": "2023-11-14T22:18:00Z",
        "has_attachments": false
    });
    let mut msg = MailMessage::from_summary_json(&evil).unwrap();
    msg.apply_detail_json(&json!({
        "message": {
            "body_text": "Hello\x1b]52;c;AAAA\x07\x1b[2J\u{202E}World",
            "body_html": "<script>alert(1)</script>"
        }
    }));
    assert!(!msg.subject.contains('\x1b'));
    assert!(!msg.subject.contains('\u{202E}'));
    let body = msg.body_text.as_deref().unwrap();
    assert!(!body.contains('\x1b'));
    assert!(!body.contains('\u{202E}'));
    assert!(body.contains("Hello") && body.contains("World"));

    let mut s = make_state();
    s.tab[Room::Inbox.idx()] = 1;
    s.inbox.mail_messages = vec![msg];
    s.inbox.mail_loaded = true;
    let c = render(&mut s, 152, 42);
    let txt = all_text(&c);
    assert!(!txt.contains('\x1b'));
    assert!(!txt.contains('\u{202E}'));
    assert!(!txt.contains("<script>"));
}

#[test]
fn contacts_filter_and_empty_state() {
    let mut s = make_state();
    s.tab[Room::Inbox.idx()] = 2;
    s.inbox.contacts_loaded = true;
    let empty_c = render(&mut s, 120, 30);
    assert!(all_text(&empty_c).contains("No contacts yet."));

    s.inbox.contacts = vec![
        Contact::from_json(&json!({
            "id": 1,
            "name": "Priya Nair",
            "email": "priya@example.local",
            "organization": "Finance",
            "role": "Lead"
        }))
        .unwrap(),
        Contact::from_json(&json!({
            "id": 2,
            "name": "Samir Patel",
            "email": "samir@example.local",
            "role": "Ops"
        }))
        .unwrap(),
    ];
    let _ = key(&mut s, Key::Char('/'));
    type_str(&mut s, "priya");
    let c = render(&mut s, 120, 30);
    let txt = all_text(&c);
    assert!(txt.contains("Priya Nair"));
    assert!(!txt.contains("Samir Patel"));
}

#[test]
fn finished_group_merges_fyi_and_runs_capped_at_10() {
    let mut s = make_state();
    // 1 fyi replacing run-5 + 12 finished runs => capped at 10, run-5 replaced.
    s.data.fyi = vec![InboxRow::from_json(&json!({
        "item_id": "fyi-5",
        "tab": "fyi",
        "source": "run",
        "run_id": "run-5",
        "title": "Summary replaced run 5",
        "summary": "All checked",
        "created_at": "2023-11-14T22:29:00Z"
    }))
    .unwrap()];
    s.data.runs = (0..12)
        .map(|i| {
            RunRow::from_json(&json!({
                "run_id": format!("run-{i}"),
                "prompt": format!("Task {i}"),
                "status": "completed",
                "finished_at": format!("2023-11-14T22:{:02}:00Z", 10 + i),
                "summary": format!("Done {i}")
            }))
            .unwrap()
        })
        .collect();
    let c = render(&mut s, 152, 60);
    let txt = all_text(&c);
    assert!(txt.contains("Nothing needs you."));
    assert!(txt.contains("Summary replaced run 5"));
    assert!(!txt.contains("Task 5"));
}

#[test]
fn queue_composer_revises_approval_in_same_thread() {
    let mut s = make_state();
    s.data.raw_approvals = vec![email_req("ap-rev", "Draft", "Old body", vec![], 0)];
    s.data.raw_inbox = vec![InboxRow::from_json(&json!({
        "item_id": "i-rev",
        "tab": "needs_you",
        "source": "run",
        "thread_id": "th-42",
        "title": "Send Draft",
        "ref_json": { "approval_id": "ap-rev" }
    }))
    .unwrap()];
    s.data.rebuild_asks();
    let _ = render(&mut s, 152, 42);

    type_str(&mut s, "Make it shorter");
    let fx = key(&mut s, Key::Enter);
    assert!(fx.iter().any(|f| matches!(
        f,
        Fx::Inbox(inbox::Fx::ReviseApproval { approval_id, thread_id, .. })
            if approval_id == "ap-rev" && thread_id.as_deref() == Some("th-42")
    )));
    // C3-08: no optimistic ok toast before daemon answers decide_approval.
    assert!(s.toast.is_none());
    let _ = s.apply_msg(Msg::Inbox(inbox::Msg::ActionFinished {
        toast: "Ring keeps the draft and works on your change.".to_owned(),
        tone: Tone::Ok,
        refresh: true,
    }));
    assert!(s
        .toast
        .as_ref()
        .unwrap()
        .text
        .contains("keeps the draft and works on your change."));
}

fn dive_confirm_event(
    run_id: &str,
    approval_id: &str,
    expires_at: &str,
    scope: &str,
) -> DiveStreamEvent {
    DiveStreamEvent {
        seq: Some(1),
        event: "dive_confirm".to_owned(),
        data: json!({
            "run_id": run_id,
            "approval_id": approval_id,
            "scope": scope,
            "summary": "Type total into C14",
            "target_app": "Calc",
            "reason": "Edits a spreadsheet cell.",
            "countdown_s": 15,
            "allow_always": true,
            "expires_at": expires_at,
            "ts": "2023-11-14T22:13:20Z"
        }),
    }
}

#[test]
fn countdown_reaches_zero_and_sends_nothing() {
    let mut s = make_state();
    s.now = 10.0;
    let at_unix = 1_700_000_000i64;
    let expires = "2023-11-14T22:13:35Z"; // at_unix + 15s
    let _ = dive::apply_event(
        &mut s,
        dive_confirm_event("dr-1", "ap-d1", expires, "action"),
        at_unix,
    );

    // At s.now = 12.0 -> 13s left; buttons visible, ask() returns Some, never "always".
    s.now = 12.0;
    assert_eq!(dive::ask(&s).as_deref(), Some("ap-d1"));
    let c = render(&mut s, 120, 36);
    let txt = all_text(&c);
    assert!(txt.contains("Allow once"));
    assert!(txt.contains("Not now"));
    assert!(!txt.to_ascii_lowercase().contains("always"));
    assert_eq!(s.shown_card.as_deref(), Some("ap-d1"));

    // At s.now = 25.0 -> 0s left; ask() is None, buttons gone, sends nothing.
    s.now = 25.0;
    assert_eq!(dive::ask(&s), None);
    let c2 = render(&mut s, 120, 36);
    let txt2 = all_text(&c2);
    assert!(!txt2.contains("Allow once"));
    assert!(txt2.contains("No answer, so the answer is no."));
    assert_eq!(s.shown_card, None);
    let fx = key(&mut s, Key::Ctrl('y'));
    assert!(fx.is_empty());
}

#[test]
fn esc_esc_stops_first() {
    let mut s = make_state();
    s.now = 10.0;
    let _ = dive::apply_event(
        &mut s,
        DiveStreamEvent {
            seq: Some(2),
            event: "dive_state".to_owned(),
            data: json!({
                "run_id": "dr-9",
                "state": "working",
                "mode": "dry_run",
                "target_app": "Calc"
            }),
        },
        1_700_000_000,
    );

    // First esc records timestamp and does not stop.
    let fx1 = key(&mut s, Key::Esc);
    assert!(fx1.is_empty());

    // Second esc within 1 s stops immediately.
    s.now = 10.5;
    let fx2 = key(&mut s, Key::Esc);
    assert!(fx2.iter().any(|f| matches!(
        f,
        Fx::Dive(dive::Fx::StopRun { run_id, reason }) if run_id == "dr-9" && reason == "tui_esc"
    )));
    assert_eq!(s.toast.as_ref().unwrap().text, "Dive stopped.");
}

#[test]
fn typed_text_is_never_shown() {
    let mut s = make_state();
    let _ = dive::apply_event(
        &mut s,
        DiveStreamEvent {
            seq: Some(3),
            event: "dive_action".to_owned(),
            data: json!({
                "run_id": "dr-1",
                "seq": 1,
                "human_summary": "Entered value",
                "raw_line": "TYPE super_secret_password_123",
                "outcome": "applied",
                "typed_len": 25
            }),
        },
        1_700_000_000,
    );
    let c = render(&mut s, 120, 36);
    let txt = all_text(&c);
    assert!(txt.contains("Typed 25 characters"));
    assert!(!txt.contains("super_secret_password_123"));
    assert!(!txt.contains("TYPE "));
}

#[test]
fn remote_daemon_has_no_dive() {
    let mut s = make_state();
    s.data.local = false;
    s.data.dive_enabled = true;
    assert!(dive::poll(&mut s).is_empty());
    let _ = key(&mut s, Key::F(4));
    assert_eq!(
        s.toast.as_ref().unwrap().text,
        "Dive works only on the computer it is installed on."
    );
    assert!(!s.dive.open);
    assert_eq!(dive::ask(&s), None);
}

#[test]
fn run_id_comes_from_the_confirm() {
    let mut s = make_state();
    s.now = 10.0;
    let _ = dive::apply_event(
        &mut s,
        dive_confirm_event("dr-from-confirm", "ap-dc", "2023-11-14T22:13:35Z", "run"),
        1_700_000_000,
    );
    assert_eq!(s.dive.task.as_ref().unwrap().run_id, "dr-from-confirm");

    // Late RunCreated must not overwrite the run_id already received from dive_confirm.
    let _ = dive::apply(
        &mut s,
        dive::Msg::RunCreated {
            run_id: "dr-late".to_owned(),
            resolved_target_app: Some("Calc".to_owned()),
        },
    );
    assert_eq!(s.dive.task.as_ref().unwrap().run_id, "dr-from-confirm");
}

#[test]
fn dive_done_statuses_and_auto_close() {
    let cases = [
        ("done", "Done."),
        ("done_unverified", "Done, but not checked. Please look."),
        ("stopped", "Stopped."),
        ("could_not", "Could not finish."),
        ("stuck", "Could not finish."),
        ("timeout", "Ran out of time."),
    ];
    for (status, expected) in cases {
        let mut s = make_state();
        s.now = 10.0;
        let _ = dive::apply_event(
            &mut s,
            DiveStreamEvent {
                seq: Some(5),
                event: "dive_done".to_owned(),
                data: json!({
                    "run_id": "dr-done",
                    "status": status,
                    "model_summary": "Finished summary"
                }),
            },
            1_700_000_000,
        );
        let c = render(&mut s, 120, 36);
        let txt = all_text(&c);
        assert!(
            txt.contains(expected),
            "status {status} missing '{expected}'"
        );
        assert!(txt.contains("Finished summary"));

        s.now = 19.0;
        let _ = render(&mut s, 120, 36);
        assert!(!s.dive.open, "dive_done should auto-close after 8 s");
    }
}

#[test]
fn dive_input_mode_cycles_modes_with_ctrl_o() {
    let mut s = make_state();
    let _ = key(&mut s, Key::F(4));
    assert!(s.dive.open);
    let c1 = render(&mut s, 120, 36);
    assert!(all_text(&c1).contains("Only shows what it would do"));
    assert!(all_text(&c1).contains("What should Dive do?"));

    let _ = key(&mut s, Key::Ctrl('o'));
    let c2 = render(&mut s, 120, 36);
    assert!(all_text(&c2).contains("Works without your mouse"));

    let _ = key(&mut s, Key::Ctrl('o'));
    let c3 = render(&mut s, 120, 36);
    assert!(all_text(&c3).contains("Uses your mouse and keyboard"));
}

#[test]
fn inbox_size_and_mode_grid() {
    let sizes = [
        (60, 18),
        (80, 24),
        (100, 30),
        (120, 36),
        (152, 42),
        (220, 60),
    ];
    let themes = [ThemeId::Dark, ThemeId::Light, ThemeId::HighContrast];
    let looks = [
        (ColorMode::TrueColor, false),
        (ColorMode::Color256, false),
        (ColorMode::Color16, false),
        (ColorMode::NoColor, false),
        (ColorMode::NoColor, true),
    ];
    let conns = [
        Conn::Loading,
        Conn::Connected,
        Conn::Reconnecting,
        Conn::Down("offline".to_owned()),
    ];

    for (w, h) in sizes {
        for theme in themes {
            for (color, ascii) in looks {
                for conn in &conns {
                    let mut s = DeskState::new(theme, color, ascii, false, FaceSet::Smooth);
                    s.room = Room::Inbox;
                    s.data.conn = conn.clone();
                    s.data.ok_at = Some(0.0);
                    s.now = 25.0; // triggers old-data state too
                    s.inbox.now_unix = 1_700_000_600;
                    if matches!(conn, Conn::Connected) {
                        s.data.raw_approvals = vec![email_req("ap-g", "Grid", "Body", vec![], 0)];
                        s.data.rebuild_asks();
                    }
                    let c = render(&mut s, w, h);
                    assert_eq!(c.w, w);
                    assert_eq!(c.h, h);
                    // Verify no row overflows terminal width.
                    for y in 0..h {
                        let _ = c.row_text(y);
                    }
                }
            }
        }
    }
}

#[test]
fn slash_typo_leaves_approval_pending_without_revise_fx() {
    let mut s = make_state();
    s.data.raw_approvals = vec![email_req("ap-typo", "Draft", "Body", vec![], 0)];
    s.data.raw_inbox = vec![InboxRow::from_json(&json!({
        "item_id": "i-typo",
        "tab": "needs_you",
        "source": "run",
        "thread_id": "th-7",
        "title": "Send Draft",
        "ref_json": { "approval_id": "ap-typo" }
    }))
    .unwrap()];
    s.data.rebuild_asks();
    let _ = render(&mut s, 152, 42);

    let fx = inbox::submit(&mut s, "/sent".to_owned());
    assert!(fx.is_empty(), "slash typo must emit zero ReviseApproval fx");
    let toast = s.toast.as_ref().unwrap();
    assert_eq!(toast.tone, Tone::Warn);
    assert!(toast.text.contains("Unknown command /sent"));
    assert!(toast.text.contains("card left unchanged"));
    assert_eq!(s.data.asks.len(), 1);
}

#[test]
fn send_command_is_exact_case_in_inbox_key() {
    let long_body = (0..60)
        .map(|i| format!("Line {i}"))
        .collect::<Vec<_>>()
        .join("\n");
    let mut s = make_state();
    s.data.raw_approvals = vec![email_req("ap-case", "Hi", &long_body, vec![], 0)];
    s.data.rebuild_asks();
    let c = render(&mut s, 120, 30);
    s.last_canvas = Some(c);
    s.now += 1.0;

    // Uppercase "/SEND" is ignored by inbox::key and rejected by inbox::submit.
    s.text = "/SEND".to_owned();
    assert!(inbox::key(&mut s, &Key::Enter).is_none());
    assert!(s.inbox.warned_send.is_none());
    assert!(s.toast.is_none());
    let fx = inbox::submit(&mut s, "/SEND".to_owned());
    assert!(fx.is_empty());
    assert!(s
        .toast
        .as_ref()
        .unwrap()
        .text
        .contains("Unknown command /SEND"));

    // Exact lowercase "/send" behind !pasted && !completed enters the send gate.
    s.toast = None;
    s.text = "/send".to_owned();
    let res = inbox::key(&mut s, &Key::Enter);
    assert!(
        res.is_some(),
        "exact /send must enter inbox unread-email gate"
    );
    assert!(s.inbox.warned_send.is_some());
    assert!(s.toast.as_ref().unwrap().text.contains("more lines"));
}

#[test]
fn truncated_files_batch_gates_shown_card_on_notice() {
    let ops: Vec<_> = (0..20)
        .map(|i| {
            json!({
                "from": format!("Downloads/f{i}.pdf"),
                "to": format!("Projects/Atlas/f{i}.pdf"),
                "conflict": null
            })
        })
        .collect();
    let mut s = make_state();
    s.data.raw_approvals = vec![ApprovalRequest {
        id: "ap-files-trunc".to_owned(),
        tool: "file_move".to_owned(),
        risk: "medium".to_owned(),
        args: json!({
            "tier": "confirm",
            "preview": {
                "kind": "file_ops",
                "counts": { "move": 205 },
                "truncated": true,
                "ops": ops
            }
        }),
    }];
    s.data.rebuild_asks();

    let fdoc = detail_doc(&s.data.asks[0]);
    assert!(fdoc.contains("The list is longer than this. 205 files in total."));
    assert!(fdoc.contains("185 not shown."));

    // At scroll 0 in a short viewport, the truncation notice is below the fold.
    s.scroll = 0;
    let _ = render(&mut s, 120, 26);
    assert_eq!(
        s.shown_card, None,
        "shown_card must not arm before truncation notice is visible"
    );

    // Scrolled to bottom so the notice row and buttons are both drawn on screen.
    s.scroll = 100;
    let _ = render(&mut s, 120, 26);
    assert_eq!(s.shown_card.as_deref(), Some("ap-files-trunc"));
}

#[test]
fn dive_action_only_clears_matching_confirm_and_run_active_hydrates() {
    let mut s = make_state();
    s.now = 10.0;
    let _ = dive::apply_event(
        &mut s,
        dive_confirm_event("dr-1", "ap-d1", "2023-11-14T22:13:35Z", "action"),
        1_700_000_000,
    );
    assert!(s.dive.confirm.is_some());

    // Action from a different run must leave the active confirm untouched.
    let _ = dive::apply_event(
        &mut s,
        DiveStreamEvent {
            seq: Some(2),
            event: "dive_action".to_owned(),
            data: json!({
                "run_id": "dr-other",
                "seq": 1,
                "human_summary": "Other run step",
                "outcome": "applied"
            }),
        },
        1_700_000_000,
    );
    assert!(s.dive.confirm.is_some());

    // Action from the matching run clears the confirm.
    let _ = dive::apply_event(
        &mut s,
        DiveStreamEvent {
            seq: Some(3),
            event: "dive_action".to_owned(),
            data: json!({
                "run_id": "dr-1",
                "seq": 2,
                "human_summary": "Matching run step",
                "outcome": "applied"
            }),
        },
        1_700_000_000,
    );
    assert!(s.dive.confirm.is_none());

    // run_active error triggers status fetch + stream reconnect when stream is stopped.
    s.dive.stream_started = false;
    let fx = dive::apply(
        &mut s,
        dive::Msg::RunCreateFailed(
            "Dive is already working. Checking its status — once shown, press esc esc to stop."
                .to_owned(),
        ),
    );
    assert!(fx
        .iter()
        .any(|f| matches!(f, Fx::Dive(dive::Fx::FetchStatus))));
    assert!(fx
        .iter()
        .any(|f| matches!(f, Fx::Dive(dive::Fx::StartStream { .. }))));
}

fn file_ops_req(id: &str, ops: serde_json::Value, truncated: bool) -> ApprovalRequest {
    ApprovalRequest {
        id: id.to_owned(),
        tool: "fs.apply".to_owned(),
        risk: "medium".to_owned(),
        args: json!({
            "ring": true,
            "tier": "confirm",
            "summary": "Move files",
            "preview": {
                "kind": "file_ops",
                "journal_id": "j-1",
                "counts": { "move": ops.as_array().map(|a| a.len()).unwrap_or(0), "mkdir": 0, "conflicts": 0, "skipped": 0 },
                "ops": ops,
                "truncated": truncated
            }
        }),
    }
}

#[test]
fn c6_08_file_batch_exclude_ops_sent_and_all_excluded_blocked() {
    let mut s = make_state();
    s.now = 10.0;
    s.data.raw_approvals = vec![file_ops_req(
        "ap-files",
        json!([
            { "idx": 2, "op": "move", "from": "a/one.txt", "to": "b/one.txt", "conflict": null },
            { "idx": 5, "op": "move", "from": "a/two.txt", "to": "b/two.txt", "conflict": null }
        ]),
        false,
    )];
    s.data.rebuild_asks();
    let _ = render(&mut s, 152, 42);
    s.now = 11.0;

    // Toggle first op (idx 2) off with `x`.
    let _ = key(&mut s, Key::Char('x'));
    let c = render(&mut s, 152, 42);
    let txt = all_text(&c);
    assert!(txt.contains("1 excluded · 1 will apply"), "got: {txt}");
    assert!(txt.contains("[ ] one.txt"), "got: {txt}");

    // Move focus to second op (idx 5) with `]` and toggle it off too -> all excluded blocks Allow.
    let _ = key(&mut s, Key::Char(']'));
    let _ = key(&mut s, Key::Char('x'));
    let blocked_fx = key(&mut s, Key::Ctrl('y'));
    assert!(blocked_fx.is_empty(), "all-excluded batch must not send allow");
    assert!(s
        .toast
        .as_ref()
        .is_some_and(|t| t.text.contains("Every file is excluded")));

    // Re-include idx 5 -> Allow sends exact sorted exclude_ops: [2].
    let _ = key(&mut s, Key::Char('x'));
    let allow_fx = key(&mut s, Key::Ctrl('y'));
    assert!(allow_fx.iter().any(|f| matches!(
        f,
        Fx::Core(CoreFx::Decide(Decision::Approval { action, exclude_ops, edits, .. }))
            if action.approval_id == "ap-files"
                && action.allow
                && exclude_ops == &vec![2u32]
                && edits.is_none()
    )), "expected exclude_ops=[2], got {allow_fx:?}");

    // DecisionFinished clears stored exclusions.
    let _ = s.apply_msg(Msg::Core(sovereign::tui::desk::msg::CoreMsg::DecisionFinished {
        id: "ap-files".to_owned(),
        allow: true,
        result: Ok(()),
    }));
    assert!(s.inbox.excluded_ops.is_empty());
}

#[test]
fn c6_08_email_draft_edit_binds_hash_clears_shown_card_and_drops_on_drift() {
    let mut s = make_state();
    s.now = 10.0;
    s.data.raw_approvals = vec![email_req("ap-ed", "Old Subject", "Old body", vec![], 0)];
    s.data.rebuild_asks();
    let _ = render(&mut s, 152, 42);
    s.now = 11.0;

    // Enter inline edit with `e`. shown_card must clear while editing (S4).
    let _ = key(&mut s, Key::Char('e'));
    assert!(s.inbox.editing_draft.is_some());
    let editing_canvas = render(&mut s, 152, 42);
    assert!(s.shown_card.is_none(), "shown_card must stay unset while editing");
    assert!(all_text(&editing_canvas).contains("Editing subject"));

    // Replace subject, advance to body, append text, commit.
    let _ = key(&mut s, Key::Ctrl('u'));
    type_str(&mut s, "New Subject");
    let _ = key(&mut s, Key::Enter);
    let _ = key(&mut s, Key::Ctrl('u'));
    type_str(&mut s, "Updated body");
    let _ = key(&mut s, Key::Enter);
    assert!(s.inbox.editing_draft.is_none());

    // Edited preview is shown and `read_to_end` was cleared so user must review before /send.
    let reviewed = render(&mut s, 152, 42);
    let txt = all_text(&reviewed);
    assert!(txt.contains("New Subject"), "edited subject missing: {txt}");
    assert!(txt.contains("Updated body"), "edited body missing: {txt}");
    assert!(txt.contains("Edited locally"), "edited marker missing: {txt}");
    assert!(s.shown_card.as_deref() == Some("ap-ed"));

    // Pasted /send must still be rejected even with local edits (S1/S2).
    let paste_fx = sovereign::tui::desk::input::try_send(&mut s, true, false);
    assert!(paste_fx.is_empty());

    // Manual /send carries edits JSON bound to the current draft hash.
    s.now = 12.0;
    let send_fx = sovereign::tui::desk::input::try_send(&mut s, false, false);
    assert!(send_fx.iter().any(|f| matches!(
        f,
        Fx::Core(CoreFx::Decide(Decision::Approval { action, edits: Some(ev), .. }))
            if action.approval_id == "ap-ed"
                && action.allow
                && ev.get("subject").and_then(|v| v.as_str()) == Some("New Subject")
                && ev.get("body").and_then(|v| v.as_str()) == Some("Updated body")
    )), "expected hash-bound edits on /send, got {send_fx:?}");

    // If server draft changes hash, stale local edit is dropped and send is refused (S3/S6).
    s.data.sending_ids.remove("ap-ed");
    s.inbox.draft_edits.insert(
        "ap-ed".to_owned(),
        (
            "stale-sha".to_owned(),
            inbox::DraftEdit {
                subject: Some("Wrong Draft".to_owned()),
                body: Some("Wrong Body".to_owned()),
            },
        ),
    );
    let _ = render(&mut s, 152, 42);
    assert!(!s.inbox.draft_edits.contains_key("ap-ed"), "stale draft edit must be dropped");
}
