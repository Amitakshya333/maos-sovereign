//! Phase 2 Mission Control TUI shell (`ratatui` + `crossterm`).

pub mod app;
pub mod approval_card;
pub mod render;
pub mod state;
pub mod theme;
pub mod views;

pub use app::run_tui_shell;
pub use approval_card::{
    compute_email_draft_sha256, ApprovalBindingState, ApprovalTier, BoundApprovalCard,
    ResolvedApprovalAction, SendCommandDecision,
};
pub use state::{
    is_loopback_url, CommandPaletteState, ConnectionState, FocusPane, LayoutHitMap, PaletteItem,
    RingFeedItem, ShellCommand, ShellOptions, ShellState, StatusSnapshot, ViewId, SLASH_COMMANDS,
};
pub use theme::{ColorMode, GlyphSet, Theme, ThemeId};
pub use views::ViewsState;
