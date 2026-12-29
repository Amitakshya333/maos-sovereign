//! Tests for Order 03: desk skeleton (grid rendering, navigation, input rules,
//! safety gates S1–S7, refetch-before-allow, lenient row parsing, asks joining,
//! slash commands, frame cadence, and non-blocking typing during slow daemon).

use axum::http::StatusCode;
use axum::response::IntoResponse;
use axum::routing::{get, post};
use axum::{Json, Router};
use serde_json::json;
use sovereign::daemon_client::DaemonClient;
use sovereign::tui::desk::app::{next_frame_ms, render};
use sovereign::tui::desk::canvas::{Canvas, Ink, Look};
use sovereign::tui::desk::chrome::pop_items;
use sovereign::tui::desk::face::FaceSet;
use sovereign::tui::desk::input::{click, decide_target, key, paste, try_send_target};
use sovereign::tui::desk::msg::{Act, CoreFx, Decision, Fx, Key, Overlay, Room, Tone};
use sovereign::tui::desk::net::{self, Ctx};
use sovereign::tui::desk::rows::{
    ago, ago_with_offset, build_asks, build_crew, clock_with_offset, infer_coworker_id,
    strip_leading_mention, AskKind, FileRow, InboxRow, Mate, ModelRow, RoutineRow, RunRow,
    ThreadRow,
};
use sovereign::tui::desk::state::{Conn, DeskState};
use sovereign::tui::shell::approval_card::{BoundApprovalCard, ResolvedApprovalAction};
use sovereign::tui::shell::theme::{ColorMode, ThemeId};
use sovereign_types::{ApprovalRequest, NetStatus, SocketObservation};
use std::path::PathBuf;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};
use tokio::net::TcpListener;
use tokio::sync::mpsc;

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
    s.data.net = Some(NetStatus::Clean);
    s.data.status.audit_ok = true;
    s.data.status.vram_used_mb = Some(5800);
    s.data.status.vram_total_mb = Some(8192);
    s.data.crew = build_crew(
        &[
            Mate::from_json(&json!({ "id": "lead", "name": "Lead", "description": "Coordinates" }))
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
    s
}

fn email_req(id: &str, subject: &str, body: &str) -> ApprovalRequest {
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
                "subject": subject,
                "body": body,
            }
        }),
    }
}

fn safe_req(id: &str, summary: &str) -> ApprovalRequest {
    ApprovalRequest {
        id: id.to_owned(),
        tool: "file_move".to_owned(),
        risk: "low".to_owned(),
        args: json!({
            "tier": "safe",
            "summary": summary,
            "preview": {
                "kind": "file_ops",
                "counts": { "move": 4 }
            }
        }),
    }
}

#[test]
fn every_room_draws_at_every_size() {
    let sizes = [
        (20, 8),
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
    let texts = ["", "/", "@", &"long ".repeat(90)];
    let overlays = [
        None,
        Some(Overlay::Search),
        Some(Overlay::Models),
        Some(Overlay::Help),
    ];

    for theme in themes {
        for (cm, ascii) in looks {
            for (w, h) in sizes {
                for room in Room::ALL {
                    for ov in overlays {
                        for txt in texts {
                            let mut s = make_state();
                            s.set_theme(theme);
                            s.look.color = cm;
                            s.look.ascii = ascii;
                            s.room = room;
                            s.overlay = ov;
                            s.set_text(txt.to_owned());
                            let c = render(&mut s, w, h);
                            assert_eq!(c.w, w);
                            assert_eq!(c.h, h);
                            if w < 60 || h < 18 {
                                let all = (0..h).map(|y| c.row_text(y)).collect::<String>();
                                assert!(
                                    all.contains("Make this pane"),
                                    "small guard missing at {w}x{h}: {all:?}"
                                );
                            }
                        }
                    }
                }
            }
        }
    }

    // Verify all non-happy states render cleanly without panicking.
    for conn in [
        Conn::Loading,
        Conn::Reconnecting,
        Conn::Down("connection refused".to_owned()),
    ] {
        let mut s = make_state();
        s.data.conn = conn;
        s.data.net = Some(NetStatus::Violation(vec![SocketObservation {
            pid: 1,
            protocol: "tcp4".to_owned(),
            local_addr: "10.0.0.1:1".to_owned(),
            remote_addr: "8.8.8.8:443".to_owned(),
        }]));
        let c = render(&mut s, 128, 36);
        assert!(c.row_text(0).contains("external connection found"));
    }
}

#[test]
fn every_room_is_reachable_by_alt_tab_click_and_search() {
    let mut s = make_state();
    for (digit, expected) in [
        ('0', Room::Home),
        ('1', Room::Team),
        ('2', Room::Code),
        ('3', Room::Inbox),
        ('4', Room::Routines),
        ('5', Room::Library),
        ('6', Room::System),
    ] {
        key(&mut s, Key::Alt(digit));
        assert_eq!(s.room, expected, "alt+{digit} mismatch");
    }

    // Cycle with Tab.
    key(&mut s, Key::Alt('0'));
    let mut visited = vec![s.room];
    for _ in 0..6 {
        key(&mut s, Key::Tab);
        visited.push(s.room);
    }
    assert_eq!(visited, Room::ALL);

    // Click top bar room buttons at wide size.
    let c = render(&mut s, 152, 42);
    s.last_canvas = Some(c);
    let top_row = s.last_canvas.as_ref().unwrap().row_text(0);
    let code_col = top_row.find("Code").unwrap() as i32;
    click(&mut s, code_col, 0);
    assert_eq!(s.room, Room::Code);

    // Search overlay reaches Library.
    key(&mut s, Key::Ctrl('k'));
    assert_eq!(s.overlay, Some(Overlay::Search));
    for ch in "Library".chars() {
        key(&mut s, Key::Char(ch));
    }
    key(&mut s, Key::Enter);
    assert_eq!(s.room, Room::Library);
}

#[test]
fn input_rules_esc_paste_drafts_and_search_on_type() {
    let mut s = make_state();
    s.room = Room::Inbox;
    s.size = (152, 42);

    // Esc clears text before going home.
    key(&mut s, Key::Char('h'));
    assert_eq!(s.text, "h");
    key(&mut s, Key::Esc);
    assert_eq!(s.text, "");
    assert_eq!(s.room, Room::Inbox);
    key(&mut s, Key::Esc);
    assert_eq!(s.room, Room::Home);

    // Paste never submits.
    paste(&mut s, "one\r\ntwo");
    assert_eq!(s.text, "one\ntwo");
    assert!(s.pasted);
    assert_eq!(s.room, Room::Home);

    // Drafts stay with their place.
    s.clear_text();
    key(&mut s, Key::Alt('1')); // Team
    key(&mut s, Key::Char('h'));
    key(&mut s, Key::Alt('3')); // Inbox
    assert_eq!(s.text, "");
    key(&mut s, Key::Alt('1')); // Back to Team
    assert_eq!(s.text, "h");

    // Typing in a room without a composer opens Search.
    key(&mut s, Key::Alt('6')); // System
    key(&mut s, Key::Char('q'));
    assert_eq!(s.overlay, Some(Overlay::Search));
    assert_eq!(s.query, "q");
    assert_eq!(s.text, "");
}

#[test]
fn ctrl_y_never_sends_email() {
    let mut s = make_state();
    s.data.raw_approvals = vec![email_req("ap-mail", "Report", "Body")];
    s.data.rebuild_asks();
    s.shown_card = Some("ap-mail".to_owned());
    s.first_seen.insert("ap-mail".to_owned(), 1.0);
    s.now = 2.0;

    let fx = decide_target(&mut s, "ap-mail", true);
    assert!(fx.is_empty());
    assert!(s
        .toast
        .as_ref()
        .is_some_and(|t| t.text == "Email leaves this device. Type /send to confirm."));
}

#[test]
fn pasted_send_is_refused() {
    let mut s = make_state();
    s.data.raw_approvals = vec![email_req("ap-mail", "Report", "Body")];
    s.data.rebuild_asks();
    s.shown_card = Some("ap-mail".to_owned());
    s.first_seen.insert("ap-mail".to_owned(), 1.0);
    s.now = 2.0;
    s.sync_first_seen();

    let fx = try_send_target(&mut s, "ap-mail", true, false);
    assert!(fx.is_empty());
    assert!(s
        .toast
        .as_ref()
        .is_some_and(|t| t.text == "Pasting cannot send an email. Type /send yourself."));
}

#[test]
fn completed_send_is_refused() {
    let mut s = make_state();
    s.room = Room::Inbox;
    s.set_text("/s".to_owned());
    let items = pop_items(&s);
    assert!(items.iter().any(|i| i.a == "/send" && i.completes_send));
    s.completed = true;
    s.data.raw_approvals = vec![email_req("ap-mail", "Report", "Body")];
    s.data.rebuild_asks();
    s.shown_card = Some("ap-mail".to_owned());
    s.first_seen.insert("ap-mail".to_owned(), 1.0);
    s.now = 2.0;
    s.sync_first_seen();

    let completed = s.completed;
    let fx = try_send_target(&mut s, "ap-mail", false, completed);
    assert!(fx.is_empty());
    assert!(s
        .toast
        .as_ref()
        .is_some_and(|t| t.text == "Pasting cannot send an email. Type /send yourself."));
}

#[test]
fn decision_needs_the_card_on_screen() {
    let mut s = make_state();
    s.data.raw_approvals = vec![safe_req("ap-1", "Move 4 files")];
    s.data.rebuild_asks();
    s.shown_card = None;
    s.first_seen.insert("ap-1".to_owned(), 0.0);
    s.now = 5.0;

    let fx = decide_target(&mut s, "ap-1", true);
    assert!(fx.is_empty());
    assert!(s
        .toast
        .as_ref()
        .is_some_and(|t| t.text == "Here is what it is asking. Decide again."));
}

#[test]
fn new_card_ignores_keys_for_600ms() {
    let mut s = make_state();
    s.data.raw_approvals = vec![safe_req("ap-1", "Move 4 files")];
    s.data.rebuild_asks();
    s.shown_card = Some("ap-1".to_owned());
    s.first_seen.insert("ap-1".to_owned(), 10.0);
    s.now = 10.59;

    let fx_early = decide_target(&mut s, "ap-1", true);
    assert!(fx_early.is_empty());

    s.now = 10.61;
    let fx_ok = decide_target(&mut s, "ap-1", true);
    assert_eq!(fx_ok.len(), 1);
}

#[test]
fn no_decision_when_disconnected() {
    let mut s = make_state();
    s.data.conn = Conn::Reconnecting;
    s.data.raw_approvals = vec![safe_req("ap-1", "Move 4 files")];
    s.data.rebuild_asks();
    s.shown_card = Some("ap-1".to_owned());
    s.first_seen.insert("ap-1".to_owned(), 0.0);
    s.now = 5.0;

    let fx = decide_target(&mut s, "ap-1", true);
    assert!(fx.is_empty());
    assert!(s
        .toast
        .as_ref()
        .is_some_and(|t| t.text == "Not connected. Decisions wait until the daemon answers."));
}

#[test]
fn changed_draft_asks_again_and_send_binds_to_drawn_draft() {
    let mut s = make_state();
    s.data.raw_approvals = vec![email_req("ap-mail", "Report", "Original body")];
    s.data.rebuild_asks();
    s.shown_card = Some("ap-mail".to_owned());
    s.now = 1.0;
    s.sync_first_seen();
    let original_sha = s.data.drawn_draft_sha.get("ap-mail").cloned().flatten();
    assert!(original_sha.is_some());

    // Mutate the draft after drawing.
    s.data.raw_approvals = vec![email_req("ap-mail", "Report", "Tampered body")];
    s.data.rebuild_asks();
    s.now = 2.0;

    let blocked = try_send_target(&mut s, "ap-mail", false, false);
    assert!(blocked.is_empty());
    assert!(s
        .toast
        .as_ref()
        .is_some_and(|t| t.text == "The draft changed. Read it again, then type /send."));

    // Re-draw new draft and verify /send binds to the drawn draft hash.
    s.sync_first_seen();
    let updated_sha = s.data.drawn_draft_sha.get("ap-mail").cloned().flatten();
    assert_ne!(original_sha, updated_sha);
    let sent = try_send_target(&mut s, "ap-mail", false, false);
    assert_eq!(sent.len(), 1);
    match &sent[0] {
        Fx::Core(CoreFx::Decide(Decision::Approval { action, .. })) => {
            assert_eq!(action.approval_id, "ap-mail");
            assert_eq!(action.draft_sha256, updated_sha);
        }
        other => panic!("unexpected fx: {other:?}"),
    }
}

#[tokio::test]
async fn submit_decision_refetches_first() {
    let posts = Arc::new(AtomicUsize::new(0));
    let posts_h = Arc::clone(&posts);
    let app = Router::new()
        .route(
            "/api/approvals",
            get(|| async { Json(json!({ "pending": [] })) }),
        )
        .route(
            "/api/approvals/{id}",
            post(move || {
                let posts = Arc::clone(&posts_h);
                async move {
                    posts.fetch_add(1, Ordering::SeqCst);
                    (StatusCode::OK, Json(json!({ "ok": true }))).into_response()
                }
            }),
        );
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let srv = tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });

    let (tx, mut rx) = mpsc::unbounded_channel();
    let client = DaemonClient::new(format!("http://{addr}"), "tok").unwrap();
    let ctx = Ctx::new(client, tx, PathBuf::from("/tmp/unused-prefs.json"));
    let action = ResolvedApprovalAction {
        approval_id: "ap-gone".to_owned(),
        allow: true,
        draft_sha256: None,
    };
    net::run(
        Fx::Core(CoreFx::Decide(Decision::Approval {
            action,
            label: "Gone".to_owned(),
            edits: None,
            exclude_ops: Vec::new(),
        })),
        &ctx,
    );
    let msg = tokio::time::timeout(Duration::from_secs(2), rx.recv())
        .await
        .unwrap()
        .unwrap();
    match msg {
        sovereign::tui::desk::msg::Msg::Core(
            sovereign::tui::desk::msg::CoreMsg::DecisionFinished { id, result, .. },
        ) => {
            assert_eq!(id, "ap-gone");
            assert!(result.is_err());
        }
        other => panic!("unexpected msg: {other:?}"),
    }
    assert_eq!(posts.load(Ordering::SeqCst), 0);
    srv.abort();
}

#[tokio::test]
async fn submit_decision_forwards_extras_only_on_allow_and_matching_hash() {
    use std::sync::Mutex;
    let bodies: Arc<Mutex<Vec<serde_json::Value>>> = Arc::new(Mutex::new(Vec::new()));
    let bodies_h = Arc::clone(&bodies);
    let pending = json!({
        "pending": [
            {
                "id": "ap-files-http",
                "tool": "file_move",
                "risk": "medium",
                "args": { "tier": "confirm", "summary": "Move", "preview": { "kind": "file_ops", "ops": [] } }
            }
        ]
    });
    let app = Router::new()
        .route("/api/approvals", get(move || {
            let p = pending.clone();
            async move { Json(p) }
        }))
        .route(
            "/api/approvals/{id}",
            post(move |Json(body): Json<serde_json::Value>| {
                let bodies = Arc::clone(&bodies_h);
                async move {
                    bodies.lock().unwrap().push(body);
                    (StatusCode::OK, Json(json!({ "ok": true }))).into_response()
                }
            }),
        );
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let srv = tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });

    let (tx, mut rx) = mpsc::unbounded_channel();
    let client = DaemonClient::new(format!("http://{addr}"), "tok").unwrap();
    let ctx = Ctx::new(client, tx, PathBuf::from("/tmp/unused-prefs.json"));

    // Allow forwards exclude_ops.
    net::run(
        Fx::Core(CoreFx::Decide(Decision::Approval {
            action: ResolvedApprovalAction {
                approval_id: "ap-files-http".to_owned(),
                allow: true,
                draft_sha256: None,
            },
            label: "Move".to_owned(),
            edits: None,
            exclude_ops: vec![2, 5],
        })),
        &ctx,
    );
    let _ = tokio::time::timeout(Duration::from_secs(2), rx.recv()).await.unwrap();

    // Deny strips edits and exclude_ops.
    net::run(
        Fx::Core(CoreFx::Decide(Decision::Approval {
            action: ResolvedApprovalAction {
                approval_id: "ap-files-http".to_owned(),
                allow: false,
                draft_sha256: None,
            },
            label: "Move".to_owned(),
            edits: Some(json!({ "subject": "Never send" })),
            exclude_ops: vec![2],
        })),
        &ctx,
    );
    let _ = tokio::time::timeout(Duration::from_secs(2), rx.recv()).await.unwrap();

    let recorded = bodies.lock().unwrap().clone();
    assert_eq!(recorded.len(), 2);
    assert_eq!(recorded[0]["allow"], true);
    assert_eq!(recorded[0]["exclude_ops"], json!([2, 5]));
    assert_eq!(recorded[1]["allow"], false);
    assert!(
        recorded[1]["exclude_ops"].is_null()
            || recorded[1]["exclude_ops"] == json!([]),
        "deny must omit or empty exclude_ops, got {}",
        recorded[1]["exclude_ops"]
    );
    assert!(recorded[1]["edits"].is_null());
    srv.abort();
}

#[test]
fn rows_survive_bad_json() {
    let empty = json!({});
    assert!(Mate::from_json(&empty).is_none());
    assert!(RunRow::from_json(&empty).is_some());
    assert!(ThreadRow::from_json(&empty).is_some());
    assert!(ThreadRow::from_json(&json!({ "archived": true })).is_none());
    assert!(InboxRow::from_json(&empty).is_none());
    assert!(RoutineRow::from_json(&empty).is_some());
    assert!(ModelRow::from_json(&empty).is_some());
    assert!(FileRow::from_json(&empty).is_some());

    let crew = build_crew(
        &[
            Mate::from_json(&json!({ "id": "lead", "name": "Lead", "description": "Hi\x1b[31m" }))
                .unwrap(),
        ],
        true,
        true,
    );
    assert_eq!(crew[0].name, "Ring");
    assert!(!crew[0].role.contains('\x1b'));
    assert_eq!(crew.last().unwrap().id, "dive");

    assert_eq!(infer_coworker_id("@Ring check this", &crew), "lead");
    assert_eq!(
        strip_leading_mention("@Ring check this", &crew),
        "check this"
    );

    assert_eq!(ago("2026-12-27T07:00:00Z", 1_798_354_830), "now");
    // Explicit offsets and Z timestamps both convert to the supplied local offset.
    assert_eq!(
        clock_with_offset("2026-12-27T09:05:00+02:00", 19_800),
        "12:35"
    );
    assert_eq!(clock_with_offset("2026-12-27T20:00:00Z", 19_800), "01:30");
    assert_eq!(clock_with_offset("2026-12-27T02:15:00Z", -28_800), "18:15");
    // Local date shift for "12 Dec" form (2026-12-12T22:00:00Z is 13 Dec in UTC+05:30, 12 Dec in UTC-08:00).
    let later = 1_798_354_830;
    assert_eq!(
        ago_with_offset("2026-12-12T22:00:00Z", later, 19_800),
        "13 Dec"
    );
    assert_eq!(
        ago_with_offset("2026-12-12T22:00:00Z", later, -28_800),
        "12 Dec"
    );
}

#[test]
fn asks_join_inbox_and_approvals() {
    let crew = build_crew(
        &[
            Mate::from_json(&json!({ "id": "lead", "name": "Lead", "description": "" })).unwrap(),
            Mate::from_json(&json!({ "id": "analyst", "name": "Analyst", "description": "" }))
                .unwrap(),
        ],
        false,
        false,
    );
    let approvals = vec![
        email_req("ap-with-row", "Weekly", "Hi"),
        safe_req("ap-no-row", "Move files"),
    ];
    let inbox = vec![
        InboxRow::from_json(&json!({
            "item_id": "in-1",
            "tab": "needs_you",
            "title": "Email ready",
            "created_at": "2026-12-27T07:00:00Z",
            "ref_json": { "approval_id": "ap-with-row" }
        }))
        .unwrap(),
        InboxRow::from_json(&json!({
            "item_id": "in-stale",
            "tab": "needs_you",
            "title": "Stale approval",
            "ref_json": { "approval_id": "ap-gone" }
        }))
        .unwrap(),
        InboxRow::from_json(&json!({
            "item_id": "in-msg",
            "tab": "needs_you",
            "title": "Question for you",
            "summary": "Pick one",
            "created_at": "2026-12-27T07:05:00Z"
        }))
        .unwrap(),
    ];
    let asks = build_asks(&approvals, &inbox, &[], &[], &crew);
    assert_eq!(asks.len(), 3);
    assert_eq!(asks[0].id, "ap-with-row");
    assert_eq!(asks[0].kind, AskKind::Email);
    assert_eq!(asks[0].item_id.as_deref(), Some("in-1"));
    assert_eq!(asks[1].id, "in-msg");
    assert_eq!(asks[1].kind, AskKind::Message);
    assert_eq!(asks[2].id, "ap-no-row");
    assert_eq!(asks[2].kind, AskKind::Files);
    assert!(asks.iter().all(|a| a.id != "in-stale"));
}

#[test]
fn unknown_command_is_not_sent_and_path_is_a_message() {
    let mut s = make_state();
    s.room = Room::Home;
    s.set_text("/bogus".to_owned());
    let fx = key(&mut s, Key::Enter);
    assert!(fx.is_empty());
    assert_eq!(s.room, Room::Home);
    assert!(s
        .toast
        .as_ref()
        .is_some_and(|t| t.text == "There is no command /bogus. Type / to see them."));

    // Path containing a second `/` is a normal message, not an unknown command.
    s.toast = None;
    s.set_text("/home/me/file".to_owned());
    let _ = key(&mut s, Key::Enter);
    assert!(s
        .toast
        .as_ref()
        .is_none_or(|t| !t.text.contains("There is no command")));
    assert_eq!(s.room, Room::Team);

    // Slashes in command arguments remain slash commands (must NOT be sent as plain messages).
    s.room = Room::Code;
    s.toast = None;
    s.set_text("/bogus cargo test crates/x".to_owned());
    let fx = key(&mut s, Key::Enter);
    assert!(fx.is_empty());
    assert!(s
        .toast
        .as_ref()
        .is_some_and(|t| t.text == "There is no command /bogus. Type / to see them."));

    s.room = Room::Code;
    s.toast = None;
    s.set_text("/run cargo test crates/x".to_owned());
    let _ = key(&mut s, Key::Enter);
    assert!(s
        .toast
        .as_ref()
        .is_none_or(|t| !t.text.contains("There is no command")));

    s.room = Room::Code;
    s.toast = None;
    s.set_text("/run dir a/b".to_owned());
    let _ = key(&mut s, Key::Enter);
    assert!(s
        .toast
        .as_ref()
        .is_none_or(|t| !t.text.contains("There is no command")));
}

#[test]
fn idle_app_draws_once_a_second() {
    let mut s = make_state();
    s.now = 100.0;
    s.life.woke = 0.0; // asleep (> 45 s)
    assert_eq!(next_frame_ms(&s), 1000);

    s.life.woke = 90.0; // awake, faces visible on Home
    assert_eq!(next_frame_ms(&s), 125);

    s.room = Room::System;
    assert_eq!(next_frame_ms(&s), 1000);

    s.data.runs.push(
        RunRow::from_json(&json!({ "run_id": "r1", "status": "running", "prompt": "work" }))
            .unwrap(),
    );
    s.room = Room::Team;
    assert_eq!(next_frame_ms(&s), 40);

    s.still = true;
    assert_eq!(next_frame_ms(&s), 250);
    s.data.runs.clear();
    assert_eq!(next_frame_ms(&s), 1000);
}

#[tokio::test]
async fn slow_daemon_does_not_block_typing() {
    let app = Router::new().route(
        "/api/health",
        get(|| async {
            tokio::time::sleep(Duration::from_secs(2)).await;
            Json(json!({ "status": "ok", "version": "0.1.0", "mode": "loopback" }))
        }),
    );
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let srv = tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });

    let (tx, _rx) = mpsc::unbounded_channel();
    let client = DaemonClient::new(format!("http://{addr}"), "tok").unwrap();
    let ctx = Ctx::new(client, tx, PathBuf::from("/tmp/unused-prefs.json"));
    net::run(Fx::Core(CoreFx::Refresh), &ctx);

    let mut s = make_state();
    let t0 = Instant::now();
    for ch in "abcdefghijklmnopqrst".chars() {
        key(&mut s, Key::Char(ch));
    }
    assert_eq!(s.text, "abcdefghijklmnopqrst");
    assert!(t0.elapsed() < Duration::from_millis(100));
    srv.abort();
}

#[test]
fn card_helper_is_accessible() {
    let card = BoundApprovalCard::from_request(&email_req("ap-x", "S", "B"));
    assert!(card.is_email_send);
}

#[test]
fn popup_renders_once_per_room_at_composer_anchor() {
    for room in [Room::Home, Room::Team, Room::Inbox] {
        let mut s = make_state();
        s.room = room;
        s.set_text("/".to_owned());
        s.popup = None;
        let c = render(&mut s, 120, 36);
        assert!(
            c.popup_anchor.is_some(),
            "room {room:?} must record composer popup_anchor"
        );
        let item_count = s.popup.as_ref().map_or(0, |p| p.items.len());
        assert!(item_count > 0, "room {room:?} must have slash completions");
        for i in 0..item_count {
            let hits = c
                .hits
                .iter()
                .filter(|h| matches!(h.act, Act::PickPopup(idx) if idx == i))
                .count();
            assert_eq!(
                hits, 1,
                "room {room:?} popup item {i} should have exactly 1 hit, got {hits}"
            );
        }
    }
}

#[test]
fn composer_left_bar_matches_corner_bg() {
    let mut s = make_state();
    s.room = Room::Home;
    let c = render(&mut s, 120, 36);
    let mut found = false;
    for y in 0..(c.h - 1) {
        for x in 0..c.w {
            if let (Some(corner), Some(bar)) = (c.cell(x, y), c.cell(x, y + 1)) {
                if corner.ch == '╭' && bar.ch == '┃' {
                    assert_eq!(
                        bar.bg, corner.bg,
                        "composer left bar bg must match rounded corner bg"
                    );
                    found = true;
                }
            }
        }
    }
    assert!(
        found,
        "expected composer rounded corner above left accent bar"
    );
}

#[test]
fn say_and_canvas_drop_escape_and_bidi() {
    let mut s = make_state();
    s.say("hi\x1b[31m\u{202E}world\u{200B}".to_owned(), Tone::Info);
    let toast = &s.toast.as_ref().unwrap().text;
    assert!(!toast.contains('\x1b'));
    assert!(!toast.contains('\u{202E}'));
    assert!(!toast.contains("[31m"));
    assert!(toast.contains("hi") && toast.contains("world"));

    let look = Look {
        color: ColorMode::TrueColor,
        ascii: false,
    };
    let mut c = Canvas::<()>::new(20, 3, s.tones.canvas, s.tones, look);
    c.put(
        0,
        0,
        "a\u{202E}\u{2066}\u{200B}\u{061C}\u{FEFF}b",
        s.tones.text,
        Ink::default(),
    );
    assert_eq!(c.row_text(0).trim_end(), "ab");
    assert_eq!(c.cell(0, 0).unwrap().extra, None);
}
