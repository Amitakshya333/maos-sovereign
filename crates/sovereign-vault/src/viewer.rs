//! Company Vault Viewer read surface (CONTRACTS 5.3): tree, links,
//! backlinks, tags, calendar, and FTS search. Thin free-function wrappers
//! over the Caller-filtered [`VaultDb`] queries; every read filters in SQL.

use crate::caller::Caller;
use crate::db::{DigestRunRow, LinkRow, NoteHit, NoteRow, VaultDb};
use sovereign_types::Result;

/// Notes visible to the caller, optionally narrowed to one scope.
pub fn list_note_index_as(
    db: &VaultDb,
    caller: &Caller,
    scope: Option<&str>,
) -> Result<Vec<NoteRow>> {
    db.list_notes_as(caller, scope)
}

/// Outgoing links of one note, resolved to caller-visible destinations.
pub fn note_links_as(db: &VaultDb, caller: &Caller, path: &str) -> Result<Vec<String>> {
    db.note_links_as(caller, path)
}

/// Backlinks of one note as `(source_path, source_title)` over
/// caller-visible sources.
pub fn note_backlinks_as(
    db: &VaultDb,
    caller: &Caller,
    path: &str,
) -> Result<Vec<(String, String)>> {
    db.note_backlinks_as(caller, path)
}

/// Every link edge with both ends visible to the caller.
pub fn list_links_as(db: &VaultDb, caller: &Caller, scope: Option<&str>) -> Result<Vec<LinkRow>> {
    db.list_links_as(caller, scope)
}

/// Tag usage over caller-visible notes as `(tag, note_count, scope)`.
pub fn list_note_tags_as(
    db: &VaultDb,
    caller: &Caller,
    scope: Option<&str>,
) -> Result<Vec<(String, u64, String)>> {
    db.list_note_tags_as(caller, scope)
}

/// FTS search over caller-visible notes (rank ordered, positive scores).
pub fn search_notes_as(
    db: &VaultDb,
    caller: &Caller,
    query: &str,
    scope: Option<&str>,
    limit: usize,
) -> Result<Vec<NoteHit>> {
    db.search_notes_as(caller, query, scope, limit)
}

/// Daily notes of one `YYYY-MM` month visible to the caller.
pub fn list_daily_notes_as(
    db: &VaultDb,
    caller: &Caller,
    month: &str,
    scope: Option<&str>,
) -> Result<Vec<NoteRow>> {
    db.list_daily_notes_as(caller, month, scope)
}

/// Completed digest runs visible to the caller, ordered by scope + date.
pub fn list_digest_runs(db: &VaultDb, caller: &Caller) -> Result<Vec<DigestRunRow>> {
    db.list_digest_runs(caller)
}
