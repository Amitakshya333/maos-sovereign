//! Phase 4 interactive Mission Control view renderers (`ratatui`).
//!
//! All 16 non-Phase-2 views share pure, testable state structs and Matte
//! Workstation line renderers with full ANSI/OSC/bidi sanitization, ASCII
//! fallbacks, and explicit loading/empty/error states.

pub mod knowledge;
pub mod ops;
pub mod vault;
pub mod workspace;

pub use knowledge::KnowledgeViewData;
pub use ops::OpsViewData;
pub use vault::{VaultSubTab, VaultViewData};
pub use workspace::WorkspaceViewData;

use crate::tui::shell::state::ViewId;

/// Aggregated state for all Phase 4 view tabs.
#[derive(Debug, Clone, Default)]
pub struct ViewsState {
    pub ops: OpsViewData,
    pub knowledge: KnowledgeViewData,
    pub vault: VaultViewData,
    pub workspace: WorkspaceViewData,
}

fn shift_idx(current: &mut usize, len: usize, delta: isize) {
    if len == 0 {
        *current = 0;
        return;
    }
    let next = (*current as isize)
        .saturating_add(delta)
        .clamp(0, len as isize - 1);
    *current = next as usize;
}

impl ViewsState {
    /// Move the active list selection cursor for Phase 4 views (`j`/`k` or arrows).
    pub fn move_selection(&mut self, view: ViewId, delta: isize) -> bool {
        match view {
            ViewId::Models => self.ops.move_models(delta),
            ViewId::Activity => self.ops.move_audit(delta),
            ViewId::Settings => self.ops.move_settings(delta),
            ViewId::Chat => shift_idx(
                &mut self.knowledge.chat_selected,
                self.knowledge.chat_sessions.len(),
                delta,
            ),
            ViewId::Code => shift_idx(
                &mut self.knowledge.code_selected,
                self.knowledge.code_files.len(),
                delta,
            ),
            ViewId::Knowledge => shift_idx(
                &mut self.knowledge.kb_selected,
                self.knowledge.kb_hits.len(),
                delta,
            ),
            ViewId::Library => shift_idx(
                &mut self.knowledge.library_selected,
                self.knowledge.library_files.len(),
                delta,
            ),
            ViewId::Evidence => shift_idx(
                &mut self.knowledge.evidence_selected,
                self.knowledge.evidence_items.len(),
                delta,
            ),
            ViewId::Artifacts => shift_idx(
                &mut self.knowledge.artifacts_selected,
                self.knowledge.artifacts.len(),
                delta,
            ),
            ViewId::Vault => self.vault.move_selection(delta),
            ViewId::Inbox => shift_idx(
                &mut self.workspace.inbox_selected,
                self.workspace.inbox_items.len(),
                delta,
            ),
            ViewId::Mail => shift_idx(
                &mut self.workspace.mail_selected,
                self.workspace.mail_messages.len(),
                delta,
            ),
            ViewId::Routines => shift_idx(
                &mut self.workspace.routines_selected,
                self.workspace.routines.len(),
                delta,
            ),
            ViewId::Contacts => shift_idx(
                &mut self.workspace.contacts_selected,
                self.workspace.contacts.len(),
                delta,
            ),
            ViewId::Memory => shift_idx(
                &mut self.workspace.memory_selected,
                self.workspace.memory_entries.len(),
                delta,
            ),
            _ => return false,
        }
        true
    }
}
