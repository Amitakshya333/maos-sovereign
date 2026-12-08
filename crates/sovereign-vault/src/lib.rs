#![forbid(unsafe_code)]

//! Company memory vault: identity, Caller filtering, raw store, facts, notes (CW-04).

pub mod access;
pub mod caller;
pub mod db;
pub mod filter;
pub mod packs;
pub mod users;

pub use access::{authorize_write, DocAccess};
pub use caller::{workstation_user_id, Caller, ClearanceLevel};
pub use db::{
    FactQuery, FactRow, NewFact, NewNote, NewSeriesPoint, NewSource, NoteRow, SeriesQuery,
    SeriesRow, VaultDb,
};
pub use filter::{build_caller_filter, CallerFilter};
pub use packs::{
    allowed_labels_for, builtin_packs, detect_labels, load_label_packs, min_level_for_labels,
    normalize_label, LabelPack, PackDetector,
};
pub use users::{NewUser, UserRecord, UserStore, RING_USERS_SCHEMA};

/// Crate version marker for workspace smoke and offline build verification.
pub fn vault_crate_version() -> &'static str {
    env!("CARGO_PKG_VERSION")
}

#[cfg(test)]
mod tests {
    use super::vault_crate_version;

    #[test]
    fn vault_crate_exposes_version() {
        assert_eq!(vault_crate_version(), env!("CARGO_PKG_VERSION"));
    }
}
