//! Tests for Order 04: Home and Team rooms (history conversion, full event table,
//! token draft/final/reply, steering notes, handoffs, owner rule, failed start,
//! strict/email card never sets shown_card, S4 scrolled-away card, S5 600 ms settle,
//! home never decides, stream restart reload, and full size/mode grid).

use serde_json::json;
use sovereign::daemon_client::reconnect::SupervisedUpdate;
use sovereign::tui::desk::app::render;
use sovereign::tui::desk::face::FaceSet;
use sovereign::tui::desk::input::{decide, key, try_send};
use sovereign::tui::desk::msg::{Key, Room};
use sovereign::tui::desk::rooms::team::{
    self, apply_ring_event, parse_thread_runs, Fx as TeamFx, Msg as TeamMsg, RunEntry, ThreadData,
};
use sovereign::tui::desk::rows::{build_crew, infer_coworker_id, Mate, ThreadRow};
use sovereign::tui::desk::state::{Conn, DeskState};
use sovereign::tui::shell::theme::{ColorMode, ThemeId};
use sovereign_types::{ApprovalRequest, NetStatus};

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
    s.data.crew = build_crew(
        &[
            Mate::from_json(&json!({ "id": "lead", "name": "Lead", "description": "Coordinates", "role_template": "lead" })).unwrap(),
            Mate::from_json(&json!({ "id": "analyst", "name": "Analyst", "description": "Compares", "role_template": "analyst" })).unwrap(),
            Mate::from_json(&json!({ "id": "writer", "name": "Writer", "description": "Writes", "role_template": "writer" })).unwrap(),
            Mate::from_json(&json!({ "id": "engineer", "name": "Engineer", "description": "Builds", "role_template": "specialist" })).unwrap(),
        ],
        true,
        true,
    );
    s.home.now_unix = 1_798_354_800;
    s.home.local_hour = 10.5;
    s.home.today_ymd = Some((2026, 12, 27));
    s.team.now_unix = 1_798_354_800;
    s
}

fn all_text(c: &sovereign::tui::desk::canvas::Canvas<sovereign::tui::desk::msg::Act>) -> String {
    (0..c.h)
        .map(|y| c.row_text(y))
        .collect::<Vec<_>>()
        .join("\n")
}

fn sample_run(run_id: &str, status: &str, prompt: &str) -> RunEntry {
    RunEntry {
        run_id: run_id.to_owned(),
        turn_index: 0,
        prompt: prompt.to_owned(),
        status: status.to_owned(),
        summary: String::new(),
        live_line: None,
        started_at: 1,
        draft_buf: String::new(),
        shown_chars: 0,
        plan: Vec::new(),
        delegations: Vec::new(),
        artifacts: Vec::new(),
        duration_secs: None,
        undoable: 0,
        details_loaded: true,
        approval_note: None,
        approval_id: None,
        steer_notes: Vec::new(),
    }
}

fn install_thread(s: &mut DeskState, who: &str, tid: &str, runs: Vec<RunEntry>) {
    s.who = who.to_owned();
    s.room = Room::Team;
    s.data.threads.push(ThreadRow {
        thread_id: tid.to_owned(),
        title: format!("@{who} thread"),
        active_run_id: runs.iter().find(|r| r.is_live()).map(|r| r.run_id.clone()),
        waiting_approval: false,
        run_count: runs.len(),
        updated_at: Some("2026-12-27T07:00:00Z".to_owned()),
        pinned: false,
        archived: false,
        who: who.to_owned(),
    });
    s.team
        .selected_thread
        .insert(who.to_owned(), Some(tid.to_owned()));
    s.team.threads.insert(
        tid.to_owned(),
        ThreadData {
            thread_id: tid.to_owned(),
            runs,
            files: Vec::new(),
            loading: false,
            details_requested: 5,
        },
    );
}

#[test]
fn history_becomes_messages() {
    let s = make_state();
    let thread_json = json!({
        "runs": [
            {
                "run_id": "run_second",
                "turn_index": 2,
                "prompt": "@analyst Check Q3",
                "status": "completed",
                "summary": "Numbers hold.",
                "plan": { "steps": [{ "title": "Compare totals", "status": "done", "tier": "safe" }] },
                "delegations": [
                    {
                        "agent": "writer",
                        "task": "Draft summary",
                        "status": "finished",
                        "report": {
                            "summary": "Ready for review.",
                            "findings": [{ "claim": "4.2% under baseline" }]
                        }
                    },
                    {
                        "agent": "engineer",
                        "task": "Verify script",
                        "status": "failed",
                        "report": {
                            "error": { "message": "Missing fixture." }
                        }
                    }
                ],
                "artifacts": [{ "path": "reports/summary.xlsx" }],
                "duration_ms": 14000,
                "undoable": [{ "journal_id": "j1" }]
            },
            {
                "run_id": "run_first",
                "turn_index": 1,
                "prompt": "First question",
                "status": "completed",
                "summary": "First answer."
            }
        ]
    });

    let runs = parse_thread_runs(&thread_json, &s.data.crew);
    assert_eq!(runs.len(), 2);
    assert_eq!(runs[0].turn_index, 1);
    assert_eq!(runs[1].prompt, "Check Q3");
    assert_eq!(runs[1].delegations.len(), 2);
    assert_eq!(runs[1].delegations[0].note, "joined to draft summary");
    assert_eq!(runs[1].delegations[0].findings, vec!["4.2% under baseline"]);
    assert_eq!(
        runs[1].delegations[1].error_msg.as_deref(),
        Some("Missing fixture.")
    );
    assert_eq!(runs[1].artifacts, vec!["summary.xlsx"]);
    assert_eq!(runs[1].duration_secs, Some(14));
    assert_eq!(runs[1].undoable, 1);
}

#[test]
fn live_run_from_events_hides_internal_ids_tools_and_thinking() {
    let mut s = make_state();
    let mut run = sample_run("run_secret_99", "running", "Prepare report");
    let events = vec![
        ("run_started", json!({ "run_id": "run_secret_99" })),
        ("thinking", json!({ "delta": "SECRET_THINKING_TEXT" })),
        ("tool_call", json!({ "name": "raw_internal_tool_xyz" })),
        (
            "tool_result",
            json!({ "name": "raw_internal_tool_xyz", "output": "ok" }),
        ),
        (
            "plan",
            json!({ "plan": { "steps": [{ "id": "stp_hidden_1", "title": "Read file", "agent": "analyst", "status": "pending", "tier": "confirm" }] } }),
        ),
        (
            "step_started",
            json!({ "step_id": "stp_hidden_1", "title": "Read file" }),
        ),
        (
            "step_result",
            json!({ "step_id": "stp_hidden_1", "title": "Read file", "status": "done" }),
        ),
        (
            "delegation",
            json!({ "agent": "writer", "task": "Write note", "status": "started" }),
        ),
        (
            "delegation",
            json!({ "agent": "writer", "task": "Write note", "status": "finished", "report": { "summary": "Note drafted." } }),
        ),
        ("token", json!({ "delta": "Draft text", "draft": true })),
        ("artifact", json!({ "path": "out/note.md" })),
        ("undo_available", json!({})),
        ("notify", json!({ "title": "All done" })),
        (
            "done",
            json!({ "status": "completed", "summary": "Final text.", "duration_ms": 5000 }),
        ),
    ];
    for (ev, data) in events {
        let _ = apply_ring_event(&mut run, ev, &data, s.now, &s.data.crew);
    }
    install_thread(&mut s, "lead", "t1", vec![run]);
    let c = render(&mut s, 152, 42);
    let txt = all_text(&c);
    assert!(!txt.contains("run_secret_99"), "run_id leaked: {txt}");
    assert!(!txt.contains("stp_hidden_1"), "step_id leaked: {txt}");
    assert!(
        !txt.contains("raw_internal_tool_xyz"),
        "tool name leaked: {txt}"
    );
    assert!(
        !txt.contains("SECRET_THINKING_TEXT"),
        "thinking leaked: {txt}"
    );
    assert!(txt.contains("Note drafted."), "delegation missing: {txt}");
    assert!(txt.contains("Undo"), "Undo link missing: {txt}");
}

#[test]
fn tokens_draft_then_final_then_reply() {
    let s = make_state();
    let mut run = sample_run("r1", "running", "p");
    apply_ring_event(
        &mut run,
        "token",
        &json!({ "delta": "first ", "draft": true }),
        1.0,
        &s.data.crew,
    );
    apply_ring_event(
        &mut run,
        "token",
        &json!({ "delta": "draft", "draft": true }),
        1.0,
        &s.data.crew,
    );
    assert_eq!(run.draft_buf, "first draft");
    apply_ring_event(
        &mut run,
        "token",
        &json!({ "delta": "final body", "draft": false }),
        1.0,
        &s.data.crew,
    );
    assert_eq!(run.draft_buf, "final body");
    apply_ring_event(
        &mut run,
        "reply",
        &json!({
            "text_md": "Reply text.",
            "citations": [{ "kind": "file", "label": "baseline.md" }]
        }),
        1.0,
        &s.data.crew,
    );
    assert_eq!(run.draft_buf, "Reply text.");
    assert_eq!(run.summary, "Reply text.");
    assert_eq!(run.artifacts, vec!["baseline.md"]);
}

#[test]
fn message_to_a_working_coworker_steers_not_starts() {
    let mut s = make_state();
    install_thread(
        &mut s,
        "analyst",
        "t1",
        vec![sample_run("r1", "running", "Compare")],
    );
    let fx = team::submit(&mut s, "only nights".to_owned());
    assert_eq!(fx.len(), 1);
    assert!(matches!(
        &fx[0],
        sovereign::tui::desk::msg::Fx::Team(TeamFx::SteerRun { run_id, note, .. })
            if run_id == "r1" && note == "only nights"
    ));
    let txt = all_text(&render(&mut s, 152, 42));
    assert!(txt.contains("Analyst reads this at the next step"), "{txt}");
}

#[test]
fn unread_note_becomes_next_message_and_applied_does_not() {
    let mut s = make_state();
    install_thread(
        &mut s,
        "analyst",
        "t1",
        vec![sample_run("r1", "running", "Work")],
    );
    let _ = team::submit(&mut s, "keep going".to_owned());
    let fx = team::apply(
        &mut s,
        TeamMsg::StreamUpdate {
            thread_id: "t1".to_owned(),
            run_id: "r1".to_owned(),
            update: SupervisedUpdate::Event(sovereign::daemon_client::ring::RingStreamFrameEvent {
                seq: Some(2),
                event: "done".to_owned(),
                data: json!({ "status": "completed", "summary": "Done." }),
            }),
        },
    );
    assert!(fx.iter().any(|f| matches!(
        f,
        sovereign::tui::desk::msg::Fx::Team(TeamFx::StartRun { prompt, .. }) if prompt == "keep going"
    )));
    assert!(s
        .toast
        .as_ref()
        .is_some_and(|t| t.text.contains("was already finishing, so this is next.")));

    // Applied note does NOT re-send as StartRun.
    let mut s2 = make_state();
    install_thread(
        &mut s2,
        "analyst",
        "t2",
        vec![sample_run("r2", "running", "Work")],
    );
    let _ = team::submit(&mut s2, "applied note".to_owned());
    let _ = team::apply(
        &mut s2,
        TeamMsg::StreamUpdate {
            thread_id: "t2".to_owned(),
            run_id: "r2".to_owned(),
            update: SupervisedUpdate::Event(sovereign::daemon_client::ring::RingStreamFrameEvent {
                seq: Some(1),
                event: "steer_applied".to_owned(),
                data: json!({ "note": "applied note" }),
            }),
        },
    );
    let fx2 = team::apply(
        &mut s2,
        TeamMsg::StreamUpdate {
            thread_id: "t2".to_owned(),
            run_id: "r2".to_owned(),
            update: SupervisedUpdate::Event(sovereign::daemon_client::ring::RingStreamFrameEvent {
                seq: Some(2),
                event: "done".to_owned(),
                data: json!({ "status": "completed", "summary": "Done." }),
            }),
        },
    );
    assert!(!fx2.iter().any(|f| matches!(
        f,
        sovereign::tui::desk::msg::Fx::Team(TeamFx::StartRun { .. })
    )));
}

#[test]
fn long_note_is_refused_and_kept() {
    let mut s = make_state();
    install_thread(
        &mut s,
        "analyst",
        "t1",
        vec![sample_run("r1", "running", "Work")],
    );
    let long = "a".repeat(501);
    let fx = team::submit(&mut s, long.clone());
    assert!(fx.is_empty());
    assert_eq!(s.text, long);
    assert!(s
        .toast
        .as_ref()
        .is_some_and(|t| t.text == "Keep it under 500 characters while Analyst is working."));
}

#[test]
fn handoff_with_at_opens_other_thread() {
    let mut s = make_state();
    install_thread(&mut s, "lead", "t-lead", vec![]);
    let fx = team::submit(&mut s, "@analyst check variance".to_owned());
    assert_eq!(s.who, "analyst");
    assert!(fx.iter().any(|f| matches!(
        f,
        sovereign::tui::desk::msg::Fx::Team(TeamFx::StartRun { who, prompt, .. })
            if who == "analyst" && prompt == "check variance"
    )));
}

#[test]
fn owner_rule_matches_the_gui() {
    let s = make_state();
    assert_eq!(infer_coworker_id("@analyst x", &s.data.crew), "analyst");
    assert_eq!(infer_coworker_id("ask @Analyst", &s.data.crew), "analyst");
    assert_eq!(infer_coworker_id("@nobody x", &s.data.crew), "lead");
    assert_eq!(infer_coworker_id("plain title", &s.data.crew), "lead");
}

#[test]
fn failed_start_keeps_the_text() {
    let mut s = make_state();
    install_thread(&mut s, "analyst", "t1", vec![]);
    let _ = team::submit(&mut s, "run this".to_owned());
    let _ = team::apply(
        &mut s,
        TeamMsg::StartFailed {
            who: "analyst".to_owned(),
            prompt: "run this".to_owned(),
            error: "daemon offline".to_owned(),
        },
    );
    assert_eq!(s.text, "run this");
    assert!(s.team.threads["t1"].runs.is_empty());
    assert!(s.toast.as_ref().is_some_and(|t| t.text == "daemon offline"));
}

#[test]
fn strict_email_card_never_sets_shown_card_and_reveal_opens_inbox() {
    let mut s = make_state();
    let mut run = sample_run("r-mail", "waiting_approval", "Send summary");
    run.approval_id = Some("ap-mail".to_owned());
    s.data.raw_approvals = vec![ApprovalRequest {
        id: "ap-mail".to_owned(),
        tool: "email_send".to_owned(),
        risk: "high".to_owned(),
        args: json!({
            "tier": "strict",
            "preview": {
                "kind": "email",
                "from": "me@example.local",
                "to": ["priya@example.local"],
                "subject": "Summary",
                "body": "Hello"
            }
        }),
    }];
    s.data.rebuild_asks();
    install_thread(&mut s, "writer", "t-mail", vec![run]);

    let c = render(&mut s, 152, 42);
    assert!(all_text(&c).contains("Read it in Inbox"));
    assert_eq!(
        s.shown_card, None,
        "strict/email card must NEVER set shown_card in Team"
    );

    // ctrl y and /send in Team move to Inbox Queue and decide nothing.
    let fx_y = decide(&mut s, true);
    assert!(fx_y.is_empty());
    assert_eq!(s.room, Room::Inbox);
    assert_eq!(s.tab[Room::Inbox.idx()], 0);
    assert!(s.open);

    s.room = Room::Team;
    let fx_send = try_send(&mut s, false, false);
    assert!(fx_send.is_empty());
    assert_eq!(s.room, Room::Inbox);
}

#[test]
fn card_scrolled_away_cannot_be_allowed_and_600ms_settle() {
    let mut s = make_state();
    let mut run = sample_run("r-safe", "waiting_approval", "Move files");
    run.approval_id = Some("ap-safe".to_owned());
    s.data.raw_approvals = vec![ApprovalRequest {
        id: "ap-safe".to_owned(),
        tool: "file_move".to_owned(),
        risk: "low".to_owned(),
        args: json!({
            "tier": "confirm",
            "summary": "Move 3 files",
            "preview": { "kind": "file_ops", "counts": { "move": 3 } }
        }),
    }];
    s.data.rebuild_asks();
    // Add extra runs before so scrolling up hides the card.
    let mut runs: Vec<RunEntry> = (0..10)
        .map(|i| {
            let mut r = sample_run(&format!("r{i}"), "completed", "Older question");
            r.summary = "Older answer line one.\nOlder answer line two.\nOlder answer line three."
                .to_owned();
            r
        })
        .collect();
    runs.push(run);
    install_thread(&mut s, "lead", "t-safe", runs);

    // At bottom: card title & buttons visible -> shown_card set.
    s.now = 10.0;
    let _ = render(&mut s, 152, 42);
    assert_eq!(s.shown_card.as_deref(), Some("ap-safe"));

    // Under 600 ms -> ignores ctrl y.
    s.now = 10.5;
    assert!(decide(&mut s, true).is_empty());

    // Scrolled away -> shown_card is None, ctrl y reveals and decides nothing.
    s.scroll = 100;
    let _ = render(&mut s, 152, 42);
    assert_eq!(s.shown_card, None);
    let fx = decide(&mut s, true);
    assert!(fx.is_empty());
    assert_eq!(s.scroll, 0);

    // Re-render after reveal, wait >= 600 ms -> now allows.
    let _ = render(&mut s, 152, 42);
    assert_eq!(s.shown_card.as_deref(), Some("ap-safe"));
    s.now = 11.0;
    assert_eq!(decide(&mut s, true).len(), 1);
}

#[test]
fn home_never_decides() {
    let mut s = make_state();
    s.room = Room::Home;
    s.data.raw_approvals = vec![ApprovalRequest {
        id: "ap-h".to_owned(),
        tool: "file_move".to_owned(),
        risk: "low".to_owned(),
        args: json!({ "tier": "confirm", "summary": "Move" }),
    }];
    s.data.rebuild_asks();
    let _ = render(&mut s, 152, 42);
    assert_eq!(s.shown_card, None);
    assert!(decide(&mut s, true).is_empty());
    assert!(key(&mut s, Key::Ctrl('y')).is_empty());
}

#[test]
fn stream_restart_reloads_the_run() {
    let mut s = make_state();
    install_thread(
        &mut s,
        "analyst",
        "t1",
        vec![sample_run("r1", "running", "Work")],
    );
    let fx = team::apply(
        &mut s,
        TeamMsg::StreamUpdate {
            thread_id: "t1".to_owned(),
            run_id: "r1".to_owned(),
            update: SupervisedUpdate::InstanceReset {
                previous_instance_id: "a".to_owned(),
                current_instance_id: "b".to_owned(),
                previous_last_seq: 5,
            },
        },
    );
    assert!(fx.iter().any(|f| matches!(
        f,
        sovereign::tui::desk::msg::Fx::Team(TeamFx::LoadRun { run_id, .. }) if run_id == "r1"
    )));
}

#[test]
fn home_and_team_grid_empty_long_and_running() {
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

    for room in [Room::Home, Room::Team] {
        for theme in themes {
            for (cm, ascii) in looks {
                for (w, h) in sizes {
                    // Empty.
                    let mut s = make_state();
                    s.set_theme(theme);
                    s.look.color = cm;
                    s.look.ascii = ascii;
                    s.room = room;
                    let c = render(&mut s, w, h);
                    assert_eq!((c.w, c.h), (w, h));

                    // Running.
                    let mut sr = make_state();
                    sr.set_theme(theme);
                    sr.look.color = cm;
                    sr.look.ascii = ascii;
                    install_thread(
                        &mut sr,
                        "analyst",
                        "t-run",
                        vec![sample_run("r-live", "running", "Working")],
                    );
                    sr.room = room;
                    let cr = render(&mut sr, w, h);
                    assert_eq!((cr.w, cr.h), (w, h));
                }
            }
        }
    }

    // Long thread (200 messages).
    let mut sl = make_state();
    let long_runs: Vec<RunEntry> = (0..200)
        .map(|i| {
            let mut r = sample_run(&format!("r-{i}"), "completed", &format!("Prompt {i}"));
            r.summary = format!("Answer {i}");
            r
        })
        .collect();
    install_thread(&mut sl, "lead", "t-long", long_runs);
    let cl = render(&mut sl, 152, 42);
    assert_eq!((cl.w, cl.h), (152, 42));
}

#[test]
fn wrapped_run_loaded_and_thread_loaded_preserve_prompt_and_answer() {
    let mut s = make_state();
    install_thread(
        &mut s,
        "inspector",
        "th_1",
        vec![sample_run("rr_1", "running", "initial prompt")],
    );

    // Exact shape returned by GET /api/ring/runs/{run_id}
    let wrapped = json!({
        "run": {
            "run_id": "rr_1",
            "turn_index": 0,
            "prompt": "@Monitor can tell hi",
            "status": "completed",
            "summary": "Hi there! How can I assist you today?",
            "undoable": []
        },
        "plan": null,
        "delegations": [],
        "artifacts": []
    });
    let _ = team::apply(
        &mut s,
        team::Msg::RunLoaded {
            thread_id: "th_1".to_owned(),
            run_id: "rr_1".to_owned(),
            value: wrapped,
        },
    );
    let run = &s.team.threads["th_1"].runs[0];
    assert_eq!(run.run_id, "rr_1");
    assert_eq!(run.prompt, "@Monitor can tell hi");
    assert_eq!(run.summary, "Hi there! How can I assist you today?");
    assert_eq!(run.status, "completed");

    // Verify rendering actually shows both question and answer in the canvas
    s.who = "inspector".to_owned();
    s.room = Room::Team;
    let c = render(&mut s, 120, 36);
    let all_text: String = (0..c.h)
        .map(|y| c.row_text(y))
        .collect::<Vec<_>>()
        .join("\n");
    assert!(
        all_text.contains("can tell hi"),
        "expected user prompt in canvas"
    );
    assert!(
        all_text.contains("Hi there! How can I assist you today?"),
        "expected coworker answer in canvas"
    );

    // Exact shape returned by GET /api/ring/threads/{thread_id} with nested thread.active_run_id
    let thread_val = json!({
        "thread": {
            "thread_id": "th_2",
            "active_run_id": "rr_2"
        },
        "runs": [{
            "run_id": "rr_2",
            "turn_index": 0,
            "prompt": "status check",
            "status": "running",
            "summary": ""
        }]
    });
    let fx = team::apply(
        &mut s,
        team::Msg::ThreadLoaded {
            thread_id: "th_2".to_owned(),
            value: thread_val,
        },
    );
    assert!(fx.iter().any(|f| matches!(
        f,
        sovereign::tui::desk::msg::Fx::Team(team::Fx::WatchRun { run_id, .. }) if run_id == "rr_2"
    )));
}
