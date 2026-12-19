use sovereign_dive::{
    ActOutcome, ClickButton, Command, Desktop, DiveError, FakeDesktop, Mode, ObsId, OpenTarget,
    ScrollDir, ScrollTarget, Settle, Target,
};
use std::time::Duration;

#[test]
fn fake_desktop_observes_fixture_and_hides_password_value() {
    let desktop = FakeDesktop::default_fixture();
    let target = Target::new(100, 200, 0xABCD);
    let obs = desktop.observe(target).expect("observe succeeds");

    assert_eq!(obs.target, target);
    assert_eq!(obs.foreground_hwnd, 0xABCD);
    assert_eq!(obs.frame_width % 28, 0);
    assert_eq!(obs.frame_height % 28, 0);
    assert_eq!(obs.password_rects_redacted, 1);

    let pw = obs
        .elements
        .iter()
        .find(|e| e.name == "Password")
        .expect("password field present");
    assert!(pw.is_password);
    assert!(pw.value_preview.is_none());

    let dbg = format!("{obs:?}");
    assert!(dbg.contains("frame_jpeg_bytes: 4"));
    assert!(!dbg.contains("255, 216"));
}

#[test]
fn act_consumes_obs_id_and_rejects_reuse_or_unknown() {
    let desktop = FakeDesktop::default_fixture();
    let target = Target::new(100, 200, 0xABCD);
    let obs = desktop.observe(target).unwrap();

    let unknown = desktop.act(
        &ObsId::from_raw("obs_never_minted"),
        &Command::Press { target_el: 1 },
        Mode::Background,
    );
    assert!(matches!(unknown, Err(DiveError::StaleObservation(_))));

    let first = desktop.act(
        &obs.obs_id,
        &Command::Press { target_el: 1 },
        Mode::Background,
    );
    assert!(matches!(first, Ok(ActOutcome::Applied { verified: false, .. })));

    let replay = desktop.act(
        &obs.obs_id,
        &Command::Press { target_el: 1 },
        Mode::Background,
    );
    assert!(matches!(replay, Err(DiveError::StaleObservation(_))));
    assert_eq!(desktop.recorded_acts().len(), 1);
}

#[test]
fn dry_run_and_settle_round_trip() {
    let desktop = FakeDesktop::default_fixture();
    desktop.push_settle(Settle::Unchanged {
        changed_ratio: 0.001,
    });
    let obs = desktop.observe(Target::new(1, 2, 3)).unwrap();
    let out = desktop
        .act(
            &obs.obs_id,
            &Command::Click {
                x: 50,
                y: 60,
                button: ClickButton::Left,
                double: false,
            },
            Mode::DryRun,
        )
        .unwrap();
    assert!(matches!(out, ActOutcome::DryRun { .. }));
    // DryRun still consumes obs_id.
    let replay = desktop.act(
        &obs.obs_id,
        &Command::Press { target_el: 1 },
        Mode::DryRun,
    );
    assert!(matches!(replay, Err(DiveError::StaleObservation(_))));
    assert!(!desktop.settle(&obs, Duration::from_millis(50)).is_changed());
}

#[test]
fn act_rejects_loop_verbs_without_consuming_obs_id() {
    let desktop = FakeDesktop::default_fixture();
    let obs = desktop.observe(Target::new(1, 2, 3)).unwrap();
    let loop_cmds = vec![
        Command::Wait { ms: 100 },
        Command::Inspect {
            x: 0,
            y: 0,
            w: 100,
            h: 100,
        },
        Command::Ask {
            question: "continue?".into(),
        },
        Command::Say {
            text: "working".into(),
        },
        Command::Done {
            summary: "ok".into(),
        },
        Command::Fail {
            reason: "nope".into(),
        },
    ];
    for cmd in loop_cmds {
        assert!(!cmd.is_os_verb());
        let res = desktop.act(&obs.obs_id, &cmd, Mode::Background);
        assert!(
            matches!(res, Err(DiveError::InvalidCommand(_))),
            "expected InvalidCommand for {}",
            cmd.verb_name()
        );
    }
    // obs_id remains usable for a real OS verb.
    assert!(desktop
        .act(
            &obs.obs_id,
            &Command::Press { target_el: 1 },
            Mode::Background
        )
        .is_ok());
}

#[test]
fn typed_text_digest_redacts_plaintext() {
    let secret = "super-secret-token-value";
    let cmd = Command::TypeEl {
        target_el: 5,
        text: secret.to_owned(),
    };
    let (len, digest) = cmd.typed_text_digest().expect("digest present");
    assert_eq!(len, secret.len());
    assert_eq!(digest.len(), 64);
    assert!(!digest.contains(secret));

    assert!(Command::TypeText {
        text: "abc".into()
    }
    .typed_text_digest()
    .is_some());
    assert!(Command::Press { target_el: 1 }.typed_text_digest().is_none());
}

#[test]
fn command_mutation_classification_and_coords() {
    assert!(Command::Press { target_el: 1 }.is_mutating());
    assert!(Command::Open {
        target: OpenTarget::App {
            name: "Notepad".into()
        }
    }
    .is_mutating());
    assert!(Command::Scroll {
        target: ScrollTarget::Element { id: 1 },
        direction: ScrollDir::Down,
        amount: 3,
    }
    .is_mutating());
    assert!(!Command::Say {
        text: "working".into()
    }
    .is_mutating());
    assert!(!Command::Done {
        summary: "ok".into()
    }
    .is_mutating());
    assert!(!Command::Wait { ms: 200 }.is_mutating());

    let desktop = FakeDesktop::default_fixture();
    let mut obs = desktop.observe(Target::new(1, 2, 3)).unwrap();
    obs.physical_left = 100;
    obs.physical_top = 50;
    obs.physical_width = 1288;
    obs.physical_height = 896;
    obs.frame_width = 644;
    obs.frame_height = 448;
    assert_eq!(obs.frame_to_physical(100, 100), (300, 250));
}
