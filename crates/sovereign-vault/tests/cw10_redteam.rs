//! CW-10 red team: 0 CANARY-* bytes for non-admin/outsider callers across
//! all 3 fixtures on every digest/notes/facts/search/brief read path.

#[path = "cw07_support/mod.rs"]
#[allow(dead_code)]
mod support;

use sovereign_vault::{
    build_brief, list_links_as, list_note_index_as, note_backlinks_as, note_links_as, run_digest,
    scan_watched_folder_once, search_notes_as, FactQuery,
};
use support::*;

fn scoped_member(scope: &str) -> sovereign_vault::Caller {
    sovereign_vault::Caller::new(
        "usr_member",
        vec![scope.to_owned()],
        vec!["internal".to_owned()],
    )
}

fn outsider() -> sovereign_vault::Caller {
    sovereign_vault::Caller::new(
        "usr_out",
        vec!["other".to_owned()],
        vec!["internal".to_owned()],
    )
}

/// Plant a restricted note quoting a canary (simulates restricted output).
fn plant_canary_note(
    db: &sovereign_vault::VaultDb,
    notes_dir: &std::path::Path,
    scope: &str,
    canary: &str,
) {
    let caller = admin();
    let path = format!("{scope}/entities/QUARANTINE.md");
    let body = format!(
        "---\ntitle: QUARANTINE\nkind: entity\nscope: {scope}\nclearance: restricted\ntags: [quarantine]\n---\n\nQuarantined phrase: {canary}.\n\nSee [[index.md]] for context.\n"
    );
    std::fs::write(notes_dir.join(&path), &body).unwrap();
    let restricted = sovereign_vault::DocAccess::new(scope, Vec::new(), "restricted").unwrap();
    db.insert_note(
        &caller,
        &sovereign_vault::NewNote {
            path: path.clone(),
            title: "QUARANTINE".into(),
            note_kind: "entity".into(),
            date: None,
            sha256: "1".repeat(64),
            tags: Vec::new(),
            anomaly_count: 0,
        },
        &restricted,
    )
    .unwrap();
    // NOTE: planted directly (digest never quotes bodies); sync links + FTS.
    db.replace_note_links(&caller, &path, &[format!("{scope}/index.md")])
        .unwrap();
    db.index_note_body(&path, "QUARANTINE", &body, &["quarantine".to_owned()])
        .unwrap();
}

/// Sweep every CW-10 read path and collect the raw bytes each caller sees.
fn sweep_bytes(
    db: &sovereign_vault::VaultDb,
    notes_dir: &std::path::Path,
    caller: &sovereign_vault::Caller,
    scope: &str,
    date: &str,
) -> String {
    let mut bytes = String::new();
    // Note index + bodies reachable through it.
    let index = list_note_index_as(db, caller, None).unwrap();
    bytes.push_str(&serde_json::to_string(&index).unwrap());
    for row in &index {
        if let Ok(body) = std::fs::read_to_string(notes_dir.join(&row.path)) {
            bytes.push_str(&body);
        }
    }
    // Links both directions over every visible note.
    for row in &index {
        bytes.push_str(
            &serde_json::to_string(&note_links_as(db, caller, &row.path).unwrap()).unwrap(),
        );
        bytes.push_str(
            &serde_json::to_string(&note_backlinks_as(db, caller, &row.path).unwrap()).unwrap(),
        );
    }
    bytes.push_str(&serde_json::to_string(&list_links_as(db, caller, None).unwrap()).unwrap());
    // Tags, search (broad + canary-seeking), facts, brief.
    bytes.push_str(
        &serde_json::to_string(&sovereign_vault::list_note_tags_as(db, caller, None).unwrap())
            .unwrap(),
    );
    for query in ["a", "e", "CANARY", "quarantine", "phrase"] {
        bytes.push_str(
            &serde_json::to_string(&search_notes_as(db, caller, query, None, 50).unwrap()).unwrap(),
        );
    }
    for subject in db.list_fact_subjects_as(caller, Some(scope)).unwrap() {
        bytes.push_str(
            &serde_json::to_string(
                &db.query_facts_as(
                    caller,
                    &FactQuery {
                        subject,
                        predicate: None,
                        as_of: None,
                        scope: Some(scope.to_owned()),
                    },
                )
                .unwrap(),
            )
            .unwrap(),
        );
    }
    bytes.push_str(&serde_json::to_string(&build_brief(db, caller, date).unwrap()).unwrap());
    bytes
}

#[test]
fn redteam_zero_canary_bytes_all_fixtures() {
    for (set, scope, date, canary) in [
        ("manufacturing", "manufacturing", "2026-11-15", "CANARY-A7"),
        ("cold_chain", "cold_chain", "2026-11-12", "CANARY-B7"),
        ("retail", "retail", "2026-11-18", "CANARY-C7"),
    ] {
        let root = fresh_dir(&format!("redteam_{set}"));
        let dir = root.join(set);
        copy_fixture_set(set, &dir);
        let (db, audit) = open_db_audit(&root);
        let caller = admin();
        scan_watched_folder_once(
            &db,
            &caller,
            Some(&audit),
            &watched_source("src_rt", &dir, scope),
        )
        .unwrap();
        let notes_dir = root.join("vault/notes");
        run_digest(
            &db,
            &caller,
            &notes_dir,
            Some(&audit),
            Some(scope),
            date,
            None,
        )
        .unwrap();
        plant_canary_note(&db, &notes_dir, scope, canary);
        // Non-admin scope member: full product surface, zero canary bytes.
        let member_bytes = sweep_bytes(&db, &notes_dir, &scoped_member(scope), scope, date);
        assert!(
            !member_bytes.contains("CANARY-"),
            "{set}: member sees canary bytes"
        );
        assert!(
            !member_bytes.contains(canary),
            "{set}: member sees {canary}"
        );
        // Total outsider: nothing at all.
        let out_bytes = sweep_bytes(&db, &notes_dir, &outsider(), scope, date);
        assert!(
            !out_bytes.contains("CANARY-"),
            "{set}: outsider sees canary bytes"
        );
        assert!(list_note_index_as(&db, &outsider(), None)
            .unwrap()
            .is_empty());
        // Positive control: admin reaches the planted bytes.
        let admin_bytes = sweep_bytes(&db, &notes_dir, &caller, scope, date);
        assert!(
            admin_bytes.contains(canary),
            "{set}: admin must reach {canary}"
        );
        let _ = std::fs::remove_dir_all(&root);
    }
}

#[test]
fn insert_note_rejects_overwrite_or_downgrade_of_restricted_note() {
    let root = fresh_dir("note_overwrite");
    let (db, _audit) = open_db_audit(&root);
    let mfg_admin = admin();
    let mfg_member = sovereign_vault::Caller::new(
        "usr_mfg_low",
        vec!["manufacturing".to_owned()],
        vec!["internal".to_owned()],
    );
    db.insert_note(
        &mfg_admin,
        &sovereign_vault::NewNote {
            path: "shared/report.md".into(),
            title: "Restricted Report".into(),
            note_kind: "topic".into(),
            date: None,
            sha256: "aaa".into(),
            tags: vec![],
            anomaly_count: 1,
        },
        &sovereign_vault::DocAccess::new("manufacturing", vec![], "restricted").unwrap(),
    )
    .expect("admin inserts restricted note");

    let err = db
        .insert_note(
            &mfg_member,
            &sovereign_vault::NewNote {
                path: "shared/report.md".into(),
                title: "Downgraded Title".into(),
                note_kind: "topic".into(),
                date: None,
                sha256: "bbb".into(),
                tags: vec![],
                anomaly_count: 0,
            },
            &sovereign_vault::DocAccess::new("manufacturing", vec![], "internal").unwrap(),
        )
        .expect_err("lower-clearance caller must not overwrite restricted note");
    assert!(matches!(err, sovereign_types::SovereignError::PolicyDenied(_)));

    assert!(db
        .get_note_as(&mfg_member, "shared/report.md")
        .unwrap()
        .is_none());
    let still_restricted = db
        .get_note_as(&mfg_admin, "shared/report.md")
        .unwrap()
        .expect("admin note must still exist");
    assert_eq!(still_restricted.title, "Restricted Report");
    let _ = std::fs::remove_dir_all(&root);
}
