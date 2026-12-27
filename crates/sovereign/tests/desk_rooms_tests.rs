//! Tests for Order 07: Library, Routines, and System desk rooms.

use ratatui::buffer::Buffer;
use ratatui::layout::Rect;
use serde_json::json;
use sovereign::daemon_client::vault::VaultGraphResponse;
use sovereign::tui::desk::app::render;
use sovereign::tui::desk::canvas::{Canvas, Look};
use sovereign::tui::desk::face::FaceSet;
use sovereign::tui::desk::msg::{self, Key, Room};
use sovereign::tui::desk::rooms::{library, routines, system};
use sovereign::tui::desk::rows::{build_crew, FileRow, Mate, ModelRow, RoutineRow, RunRow};
use sovereign::tui::desk::state::{Conn, DeskState};
use sovereign::tui::desk::tone::for_theme;
use sovereign::tui::shell::theme::{ColorMode, ThemeId};
use sovereign_safety::{AuditVerifyReport, AuditVerifyStatus};
use sovereign_types::{AuditEvent, KbHit, NetStatus, SocketObservation};
use std::path::Path;
use std::time::{SystemTime, UNIX_EPOCH};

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
    s.data.net = Some(NetStatus::Clean);
    s.data.crew = build_crew(
        &[
            Mate::from_json(&json!({ "id": "lead", "name": "Lead", "description": "Coordinates" }))
                .unwrap(),
            Mate::from_json(
                &json!({ "id": "analyst", "name": "Analyst", "description": "Compares" }),
            )
            .unwrap(),
        ],
        true,
        false,
    );
    s
}

fn make_audit_event(seq: u64, event: serde_json::Value) -> AuditEvent {
    AuditEvent {
        seq,
        ts: "2026-12-27T09:00:00Z".to_owned(),
        event,
        prev_hash: "00000000".to_owned(),
        hash: format!("abcdef{seq:02x}"),
    }
}

fn make_routine(id: &str, schedule: &str, enabled: bool) -> RoutineRow {
    RoutineRow {
        id: id.to_owned(),
        bot_id: "analyst".to_owned(),
        title_sentence: format!("Routine {id}"),
        schedule: schedule.to_owned(),
        enabled,
        fail_count: 0,
        thread_id: Some(format!("thr-{id}")),
        last_run_at: None,
        last_status: None,
        next_run_at: Some("2026-12-28T09:00:00Z".to_owned()),
        running_since: None,
    }
}

fn render_and_flush(
    s: &mut DeskState,
    w: u16,
    h: u16,
    theme: ThemeId,
    color: ColorMode,
    ascii: bool,
) {
    s.set_theme(theme);
    s.look.color = color;
    s.look.ascii = ascii;
    s.size = (w as i32, h as i32);
    let mut buf = Buffer::empty(Rect::new(0, 0, w, h));
    let full = render(s, w as i32, h as i32);
    full.flush(&mut buf, Rect::new(0, 0, w, h));
    let tones = for_theme(theme);
    let look = Look { color, ascii };
    let mut canvas = Canvas::<msg::Act>::new(w as i32, h as i32, tones.canvas, tones, look);
    match s.room {
        Room::Library => library::draw(&mut canvas, s),
        Room::Routines => routines::draw(&mut canvas, s),
        Room::System => system::draw(&mut canvas, s),
        _ => {}
    }
    canvas.flush(&mut buf, Rect::new(0, 0, w, h));
}

#[test]
fn memory_reads_the_real_shape() {
    let payload = json!({
        "about_me": [
            { "id": 11, "kind": "preference", "value": "Prefers concise summaries" }
        ],
        "coworker_memory": {
            "always": [
                { "id": 21, "kind": "rule", "value": "Use metric units" }
            ],
            "relevant": [
                { "id": 22, "kind": "fact", "value": "Fiscal year starts in April", "expires_at": "2027-04-01" }
            ]
        },
        "stats": {
            "about_me_chars": 25,
            "about_me_cap": 1000,
            "coworker_chars": 44,
            "coworker_cap": 2400
        }
    });

    let (about, coworker, chars, cap) = library::parse_memory_v2(&payload);
    assert_eq!(about.len(), 1);
    assert_eq!(about[0].id, 11);
    assert_eq!(about[0].target, "about_me");
    assert_eq!(about[0].value, "Prefers concise summaries");

    assert_eq!(coworker.len(), 2);
    assert_eq!(coworker[0].id, 21);
    assert_eq!(coworker[0].target, "coworker");
    assert_eq!(coworker[1].id, 22);
    assert_eq!(coworker[1].target, "coworker");
    assert_eq!(coworker[1].expires_at.as_deref(), Some("2027-04-01"));
    assert_eq!(chars, 44);
    assert_eq!(cap, 2400);

    // Strictly validate deletion targets.
    assert_eq!(library::validate_memory_target("about_me"), Ok("about_me"));
    assert_eq!(library::validate_memory_target("coworker"), Ok("coworker"));
    assert!(library::validate_memory_target("entries").is_err());
    assert!(library::validate_memory_target("global").is_err());
    assert!(library::validate_memory_target("").is_err());

    // Wrong `entries` shape yields empty lists instead of panicking.
    let legacy = json!({ "entries": [{ "id": 1, "value": "ignored" }] });
    let (a2, c2, _, _) = library::parse_memory_v2(&legacy);
    assert!(a2.is_empty());
    assert!(c2.is_empty());
}

#[test]
fn activity_reads_kind() {
    let with_kind = make_audit_event(1, json!({ "kind": "ring_run_completed", "type": "other" }));
    assert_eq!(system::audit_event_kind(&with_kind), "ring_run_completed");

    let fallback_type = make_audit_event(2, json!({ "type": "kb_search_done" }));
    assert_eq!(system::audit_event_kind(&fallback_type), "kb_search_done");

    let missing = make_audit_event(3, json!({}));
    assert_eq!(system::audit_event_kind(&missing), "event");
}

#[test]
fn evidence_searches_only_on_request() {
    let mut s = make_state();
    s.room = Room::Library;
    s.tab[Room::Library.idx()] = 2; // Evidence

    // Entering Evidence emits no search request.
    let fx_enter = library::enter(&mut s);
    assert!(fx_enter.is_empty());
    assert!(!s.library.evidence_searched);

    // Blank submit emits no search request.
    let fx_blank = library::submit(&mut s, "   ".to_owned());
    assert!(fx_blank.is_empty());
    assert!(!s.library.evidence_searched);

    // Explicit query emits SearchKb.
    let fx_query = library::submit(&mut s, "invoice totals".to_owned());
    assert!(s.library.evidence_searched);
    assert_eq!(fx_query.len(), 1);
    assert!(matches!(
        &fx_query[0],
        msg::Fx::Library(library::Fx::SearchKb(q)) if q == "invoice totals"
    ));
}

#[test]
fn schedules_in_local_time() {
    let ist = 5 * 3600 + 30 * 60; // UTC+05:30
    let pst = -8 * 3600; // UTC-08:00

    assert_eq!(routines::schedule_sentence("every 1h", ist), "Every hour");
    assert_eq!(
        routines::schedule_sentence("every 30m", pst),
        "Every 30 minutes"
    );
    assert_eq!(
        routines::schedule_sentence("daily 06:00", ist),
        "Every day at 11:30"
    );
    assert_eq!(
        routines::schedule_sentence("daily 02:00", pst),
        "Every day at 18:00"
    );
    // Moved day forward (+05:30).
    assert_eq!(
        routines::schedule_sentence("mondays 20:00", ist),
        "Tuesdays at 01:30"
    );
    // Moved day backward (-08:00).
    assert_eq!(
        routines::schedule_sentence("mondays 02:00", pst),
        "Sundays at 18:00"
    );
    // Weekdays with moved day keeps UTC explicitly.
    assert_eq!(
        routines::schedule_sentence("weekdays 20:00", ist),
        "Weekdays at 20:00 UTC"
    );
    assert_eq!(
        routines::schedule_sentence("weekdays 02:00", pst),
        "Weekdays at 02:00 UTC"
    );
    // Weekdays without moved day converts cleanly.
    assert_eq!(
        routines::schedule_sentence("weekdays 06:00", ist),
        "Weekdays at 11:30"
    );
    // Unknown text is passed through unchanged.
    assert_eq!(
        routines::schedule_sentence("when the invoice arrives", ist),
        "when the invoice arrives"
    );
}

#[test]
fn pause_goes_back_when_the_daemon_refuses() {
    let mut s = make_state();
    s.room = Room::Routines;
    s.routines.routines = vec![make_routine("r1", "daily 09:00", true)];
    s.routines.selected = 0;

    let fx = routines::key(&mut s, &Key::Char(' ')).unwrap();
    // Optimistically flipped to paused.
    assert!(!s.routines.routines[0].enabled);
    assert!(matches!(
        fx.first(),
        Some(msg::Fx::Routines(routines::Fx::PatchEnabled {
            id,
            enabled: false,
            prev_enabled: true,
        })) if id == "r1"
    ));

    // Daemon refuses -> state rolls back to enabled.
    let _ = routines::apply(
        &mut s,
        routines::Msg::Patched {
            id: "r1".to_owned(),
            prev_enabled: true,
            result: Err("permission denied".to_owned()),
        },
    );
    assert!(s.routines.routines[0].enabled);
}

#[test]
fn forget_and_delete_need_two_presses() {
    // Memory forget
    let mut s = make_state();
    s.room = Room::Library;
    s.tab[Room::Library.idx()] = 3; // Memory
    s.library.about_me = vec![
        library::MemoryEntry {
            id: 1,
            target: "about_me".to_owned(),
            kind: "pref".to_owned(),
            value: "First".to_owned(),
            expires_at: None,
        },
        library::MemoryEntry {
            id: 2,
            target: "about_me".to_owned(),
            kind: "pref".to_owned(),
            value: "Second".to_owned(),
            expires_at: None,
        },
    ];
    s.now = 10.0;

    let fx1 = library::key(&mut s, &Key::Char('d')).unwrap();
    assert!(fx1.is_empty());
    assert!(s.library.forget_armed.is_some());

    // Moving selection cancels armed state.
    let _ = library::key(&mut s, &Key::Down);
    assert!(s.library.forget_armed.is_none());

    // Arm on item 2, then press `d` again within 3s -> fires DeleteMemory.
    let fx2 = library::key(&mut s, &Key::Char('d')).unwrap();
    assert!(fx2.is_empty());
    s.now = 12.0;
    let fx3 = library::key(&mut s, &Key::Char('d')).unwrap();
    assert!(matches!(
        fx3.first(),
        Some(msg::Fx::Library(library::Fx::DeleteMemory { id: 2, target })) if target == "about_me"
    ));

    // Routine delete
    s.room = Room::Routines;
    s.routines.routines = vec![
        make_routine("r1", "daily 08:00", true),
        make_routine("r2", "daily 09:00", true),
    ];
    s.routines.selected = 0;
    s.now = 20.0;

    let rfx1 = routines::key(&mut s, &Key::Char('d')).unwrap();
    assert!(rfx1.is_empty());
    assert!(s.routines.delete_armed.is_some());

    // Moving selection cancels delete arm.
    let _ = routines::key(&mut s, &Key::Down);
    assert!(s.routines.delete_armed.is_none());

    // Arm on r2, wait <= 3s, confirm delete.
    let rfx2 = routines::key(&mut s, &Key::Char('d')).unwrap();
    assert!(rfx2.is_empty());
    s.now = 22.5;
    let rfx3 = routines::key(&mut s, &Key::Char('d')).unwrap();
    assert!(matches!(
        rfx3.first(),
        Some(msg::Fx::Routines(routines::Fx::Delete(id))) if id == "r2"
    ));
}

#[test]
fn trust_text_matches_net_status() {
    let obs = vec![SocketObservation {
        pid: 42,
        protocol: "tcp".to_owned(),
        local_addr: "127.0.0.1:4000".to_owned(),
        remote_addr: "198.51.100.9:443".to_owned(),
    }];
    let lan = NetStatus::LanScoped(obs.clone());
    let vio = NetStatus::Violation(obs);
    let err = NetStatus::MonitorError("down".to_owned());

    let cases: [(Option<&NetStatus>, &str, system::TrustTone); 5] = [
        (
            Some(&NetStatus::Clean),
            "Nothing has left this machine.",
            system::TrustTone::Ok,
        ),
        (
            Some(&lan),
            "Only your own network is connected.",
            system::TrustTone::Warn,
        ),
        (
            Some(&vio),
            "Something connected to the outside.",
            system::TrustTone::Bad,
        ),
        (
            Some(&err),
            "The network check is not running.",
            system::TrustTone::Warn,
        ),
        (
            None,
            "The network check is not running.",
            system::TrustTone::Muted,
        ),
    ];

    for (status, expected_text, expected_tone) in cases {
        let (text, tone) = system::overview_trust_heading(status);
        assert_eq!(text, expected_text);
        assert_eq!(tone, expected_tone);
        if !matches!(status, Some(NetStatus::Clean)) {
            assert_ne!(text, "Nothing has left this machine.");
        }
    }
}

#[test]
fn graph_is_the_same_every_time() {
    for count in [0usize, 1, 60, 500] {
        let nodes: Vec<_> = (0..count)
            .map(|i| {
                json!({
                    "id": format!("note-{i:04}.md"),
                    "title": format!("Note {i}"),
                    "scope": if i % 2 == 0 { "_company" } else { "finance" },
                    "degree": (count.saturating_sub(i)) as u64,
                })
            })
            .collect();
        let edges: Vec<_> = (1..count)
            .map(|i| {
                json!({
                    "source": format!("note-{:04}.md", i - 1),
                    "target": format!("note-{i:04}.md"),
                })
            })
            .collect();
        let resp = VaultGraphResponse { nodes, edges };
        let g1 = library::layout_graph(&resp);
        let g2 = library::layout_graph(&resp);
        assert_eq!(g1, g2);
        assert_eq!(g1.total_nodes, count);
        assert_eq!(g1.nodes.len(), count.min(60));
        for n in &g1.nodes {
            assert!((0.0..=1.0).contains(&n.x));
            assert!((0.0..=1.0).contains(&n.y));
        }
    }
}

#[test]
fn never_asks_for_the_whole_audit_log() {
    assert_eq!(system::audit_since(0), None);
    assert_eq!(system::audit_since(1), Some(1));
    assert_eq!(system::audit_since(100), Some(1));
    assert_eq!(system::audit_since(2000), Some(1));
    assert_eq!(system::audit_since(2001), Some(1));
    assert_eq!(system::audit_since(5000), Some(3000));
}

#[test]
fn programs_are_not_opened() {
    for ext in [
        "exe", "com", "bat", "cmd", "ps1", "vbs", "js", "msi", "scr", "lnk", "url", "reg", "hta",
        "sh",
    ] {
        let lower = format!("report.{ext}");
        let upper = format!("REPORT.{}", ext.to_ascii_uppercase());
        assert!(library::is_blocked_program(Path::new(&lower)), "{lower}");
        assert!(library::is_blocked_program(Path::new(&upper)), "{upper}");
        assert!(library::build_open_command(Path::new(&lower)).is_err());
    }
    assert!(!library::is_blocked_program(Path::new("report.pdf")));
    assert!(!library::is_blocked_program(Path::new("notes.txt")));
}

#[test]
fn opening_uses_no_shell() {
    let weird = Path::new("/tmp/my report; rm -rf / & echo hi.pdf");
    let cmd = library::build_open_command(weird).expect("pdf should be allowed");
    let prog = cmd.get_program().to_string_lossy().to_string();
    assert!(!prog.ends_with("sh") && prog != "cmd" && prog != "cmd.exe" && prog != "powershell");
    let args: Vec<String> = cmd
        .get_args()
        .map(|a| a.to_string_lossy().to_string())
        .collect();
    assert!(args
        .iter()
        .any(|a| a == &weird.to_string_lossy().to_string()));
}

#[test]
fn saving_never_overwrites() {
    let uniq = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_nanos();
    let dir = std::env::temp_dir().join(format!("maos_desk_rooms_save_{uniq}"));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();

    let p1 = library::unique_download_path(&dir, "budget.xlsx");
    assert_eq!(p1, dir.join("budget.xlsx"));
    std::fs::write(&p1, b"first").unwrap();

    let p2 = library::unique_download_path(&dir, "budget.xlsx");
    assert_eq!(p2, dir.join("budget (2).xlsx"));
    std::fs::write(&p2, b"second").unwrap();

    let p3 = library::unique_download_path(&dir, "budget.xlsx");
    assert_eq!(p3, dir.join("budget (3).xlsx"));

    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn secrets_are_hidden_in_activity() {
    let ev = make_audit_event(
        9,
        json!({
            "kind": "ring_step_tool",
            "api_token": "tok-123",
            "nested": {
                "clientSecret": "sec-456",
                "user_password": "pw",
                "private_key": "k-789",
                "safe_field": "visible"
            },
            "items": [
                { "accessKey": "ak-000", "label": "ok" }
            ]
        }),
    );
    let masked = system::mask_secrets_json(&ev.event);
    assert_eq!(masked["api_token"], "hidden");
    assert_eq!(masked["nested"]["clientSecret"], "hidden");
    assert_eq!(masked["nested"]["user_password"], "hidden");
    assert_eq!(masked["nested"]["private_key"], "hidden");
    assert_eq!(masked["nested"]["safe_field"], "visible");
    assert_eq!(masked["items"][0]["accessKey"], "hidden");
    assert_eq!(masked["items"][0]["label"], "ok");

    let detail = system::format_activity_detail(&ev);
    assert!(!detail.contains("tok-123"));
    assert!(!detail.contains("sec-456"));
    assert!(!detail.contains("k-789"));
    assert!(!detail.contains("ak-000"));
    assert!(detail.contains("hidden"));
    assert!(detail.contains("visible"));
}

#[test]
fn overridden_setting_is_locked() {
    let mut s = make_state();
    s.room = Room::System;
    s.tab[Room::System.idx()] = 3; // Settings
    s.system.setting_overrides.push(system::SettingOverride {
        key: "theme",
        source: "MAOS_THEME".to_owned(),
    });
    let before = s.theme;

    // With no row selected, Left/Right return None so input.rs can switch tabs.
    assert!(system::key(&mut s, &Key::Right).is_none());

    // Select Theme row and attempt to change -> refused, no SavePref fx emitted.
    s.system.setting_selected = Some(0);
    let fx = system::change_setting(&mut s, 0, true);
    assert!(fx.is_empty());
    assert_eq!(s.theme, before);
    let toast_msg = s.toast.as_ref().map(|t| t.text.as_str()).unwrap_or("");
    assert_eq!(toast_msg, "set by MAOS_THEME");
}

#[test]
fn size_and_mode_grid_renders_without_panic() {
    let sizes: [(u16, u16); 6] = [
        (60, 18),
        (80, 24),
        (100, 30),
        (120, 36),
        (152, 42),
        (220, 60),
    ];
    let modes: [(ThemeId, ColorMode, bool); 5] = [
        (ThemeId::Dark, ColorMode::TrueColor, false),
        (ThemeId::Light, ColorMode::Color256, false),
        (ThemeId::HighContrast, ColorMode::Color16, false),
        (ThemeId::Dark, ColorMode::NoColor, false),
        (ThemeId::Dark, ColorMode::NoColor, true),
    ];

    for variant in 0..4 {
        let mut s = make_state();
        match variant {
            0 => {} // empty
            1 => {
                // loading
                s.data.conn = Conn::Loading;
                s.data.loaded = false;
                s.data.vault_graph_open = true;
            }
            2 => {
                // error
                s.library.error = Some("vault unavailable".to_owned());
                s.routines.error = Some("routines unavailable".to_owned());
                s.data.net = Some(NetStatus::Violation(vec![SocketObservation {
                    pid: 1,
                    protocol: "tcp".to_owned(),
                    local_addr: "127.0.0.1:4000".to_owned(),
                    remote_addr: "203.0.113.1:443".to_owned(),
                }]));
                s.system.audit_report = Some(AuditVerifyReport {
                    ok: false,
                    status: AuditVerifyStatus::Tampered,
                    checked_events: 100,
                    error: Some("bad hash".to_owned()),
                });
            }
            _ => {
                // full 500 rows
                s.library.vault_loaded = true;
                s.library.vault_groups = vec![library::VaultGroup {
                    header: "Company".to_owned(),
                    scope: "_company".to_owned(),
                    items: (0..500)
                        .map(|i| library::VaultItem {
                            path: format!("notes/n{i}.md"),
                            scope: "_company".to_owned(),
                            title: format!("Note {i}"),
                            date: Some("2026-12-27".to_owned()),
                            anomaly_count: if i % 10 == 0 { 2 } else { 0 },
                            tags: vec!["ops".to_owned(), "daily".to_owned()],
                            snippet: None,
                        })
                        .collect(),
                }];
                s.data.files = (0..500)
                    .map(|i| FileRow {
                        id: format!("f{i}"),
                        name: format!("file_{i}.pdf"),
                        kind: "pdf".to_owned(),
                        vpath: format!("/tmp/file_{i}.pdf"),
                        role: if i % 2 == 0 {
                            "produced".to_owned()
                        } else {
                            "input".to_owned()
                        },
                        artifact_id: Some(format!("a{i}")),
                        thread_id: Some(format!("t{i}")),
                    })
                    .collect();
                s.library.evidence_searched = true;
                s.library.evidence_hits = (0..500)
                    .map(|i| KbHit {
                        doc_id: format!("d{i}"),
                        chunk_id: format!("c{i}"),
                        text: format!("Evidence snippet {i}\nSecond line"),
                        score: 0.9,
                        source_path: format!("/docs/doc_{i}.pdf"),
                        page: Some((i % 20 + 1) as u32),
                        requires_review: i % 7 == 0,
                    })
                    .collect();
                s.library.about_me = (0..250)
                    .map(|i| library::MemoryEntry {
                        id: i,
                        target: "about_me".to_owned(),
                        kind: "pref".to_owned(),
                        value: format!("Memory about {i}"),
                        expires_at: None,
                    })
                    .collect();
                s.library.coworker_memory = (250..500)
                    .map(|i| library::MemoryEntry {
                        id: i,
                        target: "coworker".to_owned(),
                        kind: "fact".to_owned(),
                        value: format!("Coworker fact {i}"),
                        expires_at: Some("2027-01-01".to_owned()),
                    })
                    .collect();
                s.routines.loaded = true;
                s.routines.routines = (0..500)
                    .map(|i| make_routine(&format!("r{i}"), "weekdays 09:00", i % 5 != 0))
                    .collect();
                s.routines.runs = (0..5)
                    .map(|i| routines::RoutineRunRow {
                        status: "completed".to_owned(),
                        at: "2026-12-27T09:00:00Z".to_owned(),
                        summary: format!("Run {i} ok"),
                    })
                    .collect();
                s.data.models = (0..50)
                    .map(|i| ModelRow {
                        id: format!("model-{i}"),
                        resident: i == 0,
                        size_bytes: Some(4_000_000_000),
                        available: true,
                        missing_reason: None,
                    })
                    .collect();
                s.data.runs = (0..10)
                    .map(|i| RunRow {
                        run_id: format!("run-{i}"),
                        thread_id: Some(format!("thr-{i}")),
                        prompt: format!("Prompt {i}"),
                        status: if i == 0 {
                            "running".to_owned()
                        } else {
                            "completed".to_owned()
                        },
                        stage: None,
                        created_at: Some("2026-12-27T09:00:00Z".to_owned()),
                        finished_at: None,
                        summary: "done".to_owned(),
                        undoable: 0,
                    })
                    .collect();
                s.system.audit_checked = true;
                s.system.audit_report = Some(AuditVerifyReport {
                    ok: true,
                    status: AuditVerifyStatus::Verified,
                    checked_events: 5000,
                    error: None,
                });
                s.system.audit_events = (0..500)
                    .map(|i| {
                        make_audit_event(
                            i,
                            json!({ "kind": "ring_run_completed", "token": "secret" }),
                        )
                    })
                    .collect();
            }
        }

        let rooms: [(Room, usize); 3] =
            [(Room::Library, 4), (Room::Routines, 2), (Room::System, 4)];
        for (room, tab_count) in rooms {
            s.room = room;
            for tab in 0..tab_count {
                s.tab[room.idx()] = tab;
                for &(w, h) in &sizes {
                    for &(theme, color, ascii) in &modes {
                        render_and_flush(&mut s, w, h, theme, color, ascii);
                    }
                }
            }
        }
    }
}
