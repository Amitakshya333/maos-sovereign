//! CW-10 vault viewer reads: tree, note, backlinks, tags, graph, calendar,
//! and FTS search — all Caller-filtered in SQL, restricted rows hidden and
//! uncounted.

#[path = "cw07_support/mod.rs"]
#[allow(dead_code)]
mod support;

use sovereign_vault::{
    list_links_as, list_note_index_as, note_backlinks_as, note_links_as, run_digest,
    scan_watched_folder_once, search_notes_as,
};
use support::*;

fn member() -> sovereign_vault::Caller {
    sovereign_vault::Caller::new(
        "usr_mfg",
        vec!["manufacturing".to_owned()],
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

fn digest_fixture(root: &std::path::Path) -> (sovereign_vault::VaultDb, std::path::PathBuf) {
    let dir = root.join("mfg");
    copy_fixture_set("manufacturing", &dir);
    let (db, audit) = open_db_audit(root);
    let caller = admin();
    scan_watched_folder_once(
        &db,
        &caller,
        Some(&audit),
        &watched_source("src_mfg", &dir, "manufacturing"),
    )
    .unwrap();
    let notes_dir = root.join("vault/notes");
    run_digest(
        &db,
        &caller,
        &notes_dir,
        Some(&audit),
        Some("manufacturing"),
        "2026-11-15",
        None,
    )
    .unwrap();
    (db, notes_dir)
}

/// Tree lists visible notes grouped by scope; outsiders see nothing.
#[test]
fn tree_lists_visible_notes_per_scope() {
    let root = fresh_dir("viewer_tree");
    let (db, _notes) = digest_fixture(&root);
    let rows = list_note_index_as(&db, &member(), None).unwrap();
    assert!(!rows.is_empty());
    assert!(rows.iter().all(|r| r.scope == "manufacturing"));
    assert!(rows.iter().any(|r| r.note_kind == "daily"));
    assert!(rows.iter().any(|r| r.note_kind == "entity"));
    assert!(rows.iter().any(|r| r.note_kind == "metric"));
    assert!(rows.iter().any(|r| r.note_kind == "index"));
    assert!(list_note_index_as(&db, &outsider(), None)
        .unwrap()
        .is_empty());
    let _ = std::fs::remove_dir_all(&root);
}

/// Outgoing links resolve to visible notes; backlinks carry source titles.
#[test]
fn links_and_backlinks_resolve() {
    let root = fresh_dir("viewer_links");
    let (db, _notes) = digest_fixture(&root);
    let caller = member();
    let links = note_links_as(&db, &caller, "manufacturing/daily/2026-11-15.md").unwrap();
    assert!(
        links.iter().any(|p| p.contains("entities/M-102.md")),
        "{links:?}"
    );
    let backs = note_backlinks_as(&db, &caller, "manufacturing/entities/M-102.md").unwrap();
    assert!(backs
        .iter()
        .any(|(src, _)| src == "manufacturing/daily/2026-11-15.md"));
    // Unknown paths read empty, never error.
    assert!(note_links_as(&db, &caller, "manufacturing/nope.md")
        .unwrap()
        .is_empty());
    assert!(list_links_as(&db, &outsider(), None).unwrap().is_empty());
    assert!(!list_links_as(&db, &caller, None).unwrap().is_empty());
    let _ = std::fs::remove_dir_all(&root);
}

/// Restricted backlinks are hidden AND uncounted for uncleared callers.
#[test]
fn restricted_backlinks_hidden_and_uncounted() {
    let root = fresh_dir("viewer_restricted");
    let (db, notes_dir) = digest_fixture(&root);
    let caller = admin();
    // A restricted note linking a visible entity note.
    let secret_path = "manufacturing/entities/SECRET.md";
    std::fs::write(
        notes_dir.join(secret_path),
        "---\ntitle: SECRET\nkind: entity\nscope: manufacturing\nclearance: restricted\ntags: [secret]\n---\n\nSee [[entities/M-102.md]] for context.\n",
    )
    .unwrap();
    let restricted =
        sovereign_vault::DocAccess::new("manufacturing", Vec::new(), "restricted").unwrap();
    db.insert_note(
        &caller,
        &sovereign_vault::NewNote {
            path: secret_path.into(),
            title: "SECRET".into(),
            note_kind: "entity".into(),
            date: None,
            sha256: "0".repeat(64),
            tags: vec!["secret".into()],
            anomaly_count: 0,
        },
        &restricted,
    )
    .unwrap();
    db.replace_note_links(
        &caller,
        secret_path,
        &["manufacturing/entities/M-102.md".to_owned()],
    )
    .unwrap();
    db.index_note_body(
        secret_path,
        "SECRET",
        "See [[entities/M-102.md]] for context.",
        &["secret".to_owned()],
    )
    .unwrap();
    // Member: no secret in backlinks, counts, tags, or search.
    let member_backs =
        note_backlinks_as(&db, &member(), "manufacturing/entities/M-102.md").unwrap();
    assert!(!member_backs.iter().any(|(src, _)| src == secret_path));
    assert!(list_note_index_as(&db, &member(), None)
        .unwrap()
        .iter()
        .all(|r| r.path != secret_path));
    let tags = sovereign_vault::list_note_tags_as(&db, &member(), None).unwrap();
    assert!(!tags.iter().any(|(tag, _, _)| tag == "secret"));
    assert!(search_notes_as(&db, &member(), "SECRET", None, 20)
        .unwrap()
        .is_empty());
    // Admin positive control: the secret resolves everywhere.
    let admin_backs = note_backlinks_as(&db, &caller, "manufacturing/entities/M-102.md").unwrap();
    assert!(admin_backs.iter().any(|(src, _)| src == secret_path));
    assert!(!search_notes_as(&db, &caller, "SECRET", None, 20)
        .unwrap()
        .is_empty());
    let _ = std::fs::remove_dir_all(&root);
}

/// FTS search: terms match, scope narrows, limit binds, rank orders.
#[test]
fn search_finds_terms_with_scope_and_limit() {
    let root = fresh_dir("viewer_search");
    let (db, _notes) = digest_fixture(&root);
    let caller = member();
    let hits = search_notes_as(&db, &caller, "M-102", None, 20).unwrap();
    assert!(!hits.is_empty());
    assert!(hits.iter().all(|h| h.scope == "manufacturing"));
    assert!(hits[0].score > 0.0);
    assert!(!hits[0].snippet.is_empty());
    let scoped = search_notes_as(&db, &caller, "M-102", Some("other"), 20).unwrap();
    assert!(scoped.is_empty());
    let one = search_notes_as(&db, &caller, "M-102", None, 1).unwrap();
    assert_eq!(one.len(), 1);
    // Special characters never break the query.
    assert!(search_notes_as(&db, &caller, "M-102\" OR \"1\"=\"1", None, 20).is_ok());
    assert!(search_notes_as(&db, &caller, "", None, 20)
        .unwrap()
        .is_empty());
    let _ = std::fs::remove_dir_all(&root);
}

/// Calendar serves daily notes per month with anomaly counts.
#[test]
fn calendar_lists_daily_notes_per_month() {
    let root = fresh_dir("viewer_calendar");
    let dir = root.join("mfg");
    copy_fixture_set("manufacturing", &dir);
    let (db, audit) = open_db_audit(&root);
    let caller = admin();
    scan_watched_folder_once(
        &db,
        &caller,
        Some(&audit),
        &watched_source("src_mfg", &dir, "manufacturing"),
    )
    .unwrap();
    let notes_dir = root.join("vault/notes");
    for date in ["2026-11-15", "2026-12-04"] {
        run_digest(
            &db,
            &caller,
            &notes_dir,
            Some(&audit),
            Some("manufacturing"),
            date,
            None,
        )
        .unwrap();
    }
    let days = sovereign_vault::list_daily_notes_as(&db, &member(), "2026-11", None).unwrap();
    assert_eq!(days.len(), 1);
    assert_eq!(days[0].date.as_deref(), Some("2026-11-15"));
    assert!(days[0].anomaly_count > 0);
    let dec = sovereign_vault::list_daily_notes_as(&db, &member(), "2026-12", None).unwrap();
    assert_eq!(dec.len(), 1);
    assert!(
        sovereign_vault::list_daily_notes_as(&db, &outsider(), "2026-11", None)
            .unwrap()
            .is_empty()
    );
    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn obsidian_wikilink_resolves_same_scope_unique_vault_wide_and_unresolved() {
    let root = fresh_dir("obsidian_wikilinks");
    let (db, _audit) = open_db_audit(&root);
    let caller = admin();

    let ops = sovereign_vault::DocAccess::new("operations", Vec::new(), "internal").unwrap();
    let fin = sovereign_vault::DocAccess::new("finance", Vec::new(), "internal").unwrap();
    let hr = sovereign_vault::DocAccess::new("hr", Vec::new(), "internal").unwrap();

    for (path, title, kind, access) in [
        ("operations/daily/2026-11-15.md", "Daily", "daily", &ops),
        ("operations/entities/M-101.md", "M-101", "entity", &ops),
        ("operations/shared.md", "Ops Shared", "index", &ops),
        ("finance/shared.md", "Finance Shared", "index", &fin),
        ("finance/index.md", "Finance", "index", &fin),
        ("hr/index.md", "HR", "index", &hr),
    ] {
        db.insert_note(
            &caller,
            &sovereign_vault::NewNote {
                path: path.into(),
                title: title.into(),
                note_kind: kind.into(),
                date: None,
                sha256: "0".repeat(64),
                tags: vec![],
                anomaly_count: 0,
            },
            access,
        )
        .unwrap();
    }

    assert_eq!(
        db.resolve_wikilink_as(&caller, Some("operations/daily/2026-11-15.md"), "entities/M-101")
            .unwrap()
            .as_deref(),
        Some("operations/entities/M-101.md")
    );
    assert_eq!(
        db.resolve_wikilink_as(&caller, Some("finance/index.md"), "entities/M-101")
            .unwrap()
            .as_deref(),
        Some("operations/entities/M-101.md")
    );
    assert_eq!(
        db.resolve_wikilink_as(&caller, Some("hr/index.md"), "shared").unwrap(),
        None
    );
    assert_eq!(
        db.resolve_wikilink_as(&caller, Some("operations/daily/2026-11-15.md"), "entities/NOPE")
            .unwrap(),
        None
    );
    db.sync_note_markdown_links(
        &caller,
        "operations/daily/2026-11-15.md",
        "See [[entities/M-101]] and [[does_not_exist]].",
        &[],
    )
    .unwrap();
    let stored = note_links_as(&db, &caller, "operations/daily/2026-11-15.md").unwrap();
    assert_eq!(stored, vec!["operations/entities/M-101.md".to_owned()]);
    assert!(
        note_backlinks_as(&db, &caller, "operations/entities/M-101.md")
            .unwrap()
            .iter()
            .any(|(src, _)| src == "operations/daily/2026-11-15.md")
    );
    assert_eq!(sovereign_vault::fmt_num(82.55000000000001), "82.55");
    let _ = std::fs::remove_dir_all(&root);
}
