//! State machine, view routing, keybindings, and paste-safety rules for the Phase 2 TUI shell.

use crate::cli_output::sanitize_terminal_text;
use crate::daemon_client::core::DaemonStatusInfo;
use crate::daemon_client::reconnect::SupervisedUpdate;
use crate::daemon_client::ring::RingStreamFrameEvent;
use crate::tui::shell::approval_card::{
    ApprovalBindingState, BoundApprovalCard, ResolvedApprovalAction, SendCommandDecision,
};
use crate::tui::shell::theme::{ColorMode, GlyphSet, Theme, ThemeId};
use crate::tui::shell::views::ViewsState;
use crossterm::event::{KeyCode, KeyEvent, KeyEventKind, KeyModifiers};
use sovereign_types::NetStatus;
use std::net::{Ipv4Addr, Ipv6Addr};
use std::time::{Duration, Instant};

const MAX_RING_FEED_ITEMS: usize = 500;
const DIVE_ESC_ESC_WINDOW: Duration = Duration::from_millis(700);

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ViewId {
    Cockpit,
    Ring,
    Approvals,
    Chat,
    Code,
    Inbox,
    Mail,
    Routines,
    Vault,
    Settings,
    Activity,
    Contacts,
    Library,
    Memory,
    Evidence,
    Knowledge,
    Models,
    Artifacts,
    Monitor,
}

impl ViewId {
    pub const ALL: [ViewId; 19] = [
        Self::Cockpit,
        Self::Ring,
        Self::Approvals,
        Self::Chat,
        Self::Code,
        Self::Inbox,
        Self::Mail,
        Self::Routines,
        Self::Vault,
        Self::Settings,
        Self::Activity,
        Self::Contacts,
        Self::Library,
        Self::Memory,
        Self::Evidence,
        Self::Knowledge,
        Self::Models,
        Self::Artifacts,
        Self::Monitor,
    ];

    pub const RAIL_ORDER: [ViewId; 19] = Self::ALL;

    pub const fn label(self) -> &'static str {
        match self {
            Self::Cockpit => "Cockpit",
            Self::Ring => "Coworkers",
            Self::Approvals => "Approvals",
            Self::Chat => "Chat",
            Self::Code => "Code",
            Self::Inbox => "Inbox",
            Self::Mail => "Mail",
            Self::Routines => "Routines",
            Self::Vault => "Vault",
            Self::Settings => "Settings",
            Self::Activity => "Activity",
            Self::Contacts => "Contacts",
            Self::Library => "Library",
            Self::Memory => "Memory",
            Self::Evidence => "Evidence",
            Self::Knowledge => "Knowledge",
            Self::Models => "Models",
            Self::Artifacts => "Artifacts",
            Self::Monitor => "Monitor",
        }
    }

    pub const fn short_label(self) -> &'static str {
        match self {
            Self::Cockpit => "CPK",
            Self::Ring => "RNG",
            Self::Approvals => "APR",
            Self::Chat => "CHT",
            Self::Code => "COD",
            Self::Inbox => "INB",
            Self::Mail => "MAL",
            Self::Routines => "RTN",
            Self::Vault => "VLT",
            Self::Settings => "SET",
            Self::Activity => "ACT",
            Self::Contacts => "CNT",
            Self::Library => "LIB",
            Self::Memory => "MEM",
            Self::Evidence => "EVD",
            Self::Knowledge => "KNO",
            Self::Models => "MDL",
            Self::Artifacts => "ART",
            Self::Monitor => "NET",
        }
    }

    pub const fn g_chord(self) -> char {
        match self {
            Self::Cockpit => 'k',
            Self::Ring => 'r',
            Self::Approvals => 'q',
            Self::Chat => 'h',
            Self::Code => 'c',
            Self::Inbox => 'i',
            Self::Mail => 'm',
            Self::Routines => 'o',
            Self::Vault => 'v',
            Self::Settings => 's',
            Self::Activity => 'a',
            Self::Contacts => 'p',
            Self::Library => 'l',
            Self::Memory => 'y',
            Self::Evidence => 'e',
            Self::Knowledge => 'b',
            Self::Models => 'd',
            Self::Artifacts => 'f',
            Self::Monitor => 'n',
        }
    }

    pub fn from_g_chord(ch: char) -> Option<Self> {
        match ch.to_ascii_lowercase() {
            'k' => Some(Self::Cockpit),
            'r' => Some(Self::Ring),
            'q' => Some(Self::Approvals),
            'h' => Some(Self::Chat),
            'c' => Some(Self::Code),
            'i' => Some(Self::Inbox),
            'm' => Some(Self::Mail),
            'o' => Some(Self::Routines),
            'v' => Some(Self::Vault),
            's' => Some(Self::Settings),
            'a' => Some(Self::Activity),
            'p' => Some(Self::Contacts),
            'l' => Some(Self::Library),
            'y' => Some(Self::Memory),
            'e' => Some(Self::Evidence),
            'b' => Some(Self::Knowledge),
            'd' => Some(Self::Models),
            'f' => Some(Self::Artifacts),
            'n' => Some(Self::Monitor),
            _ => None,
        }
    }

    pub fn from_alt_digit(ch: char) -> Option<Self> {
        match ch {
            '1' => Some(Self::Cockpit),
            '2' => Some(Self::Ring),
            '3' => Some(Self::Approvals),
            '4' => Some(Self::Chat),
            '5' => Some(Self::Code),
            '6' => Some(Self::Inbox),
            '7' => Some(Self::Mail),
            '8' => Some(Self::Routines),
            '9' => Some(Self::Vault),
            '0' => Some(Self::Settings),
            _ => None,
        }
    }

    pub const fn alt_shortcut(self) -> Option<&'static str> {
        match self {
            Self::Cockpit => Some("Alt+1"),
            Self::Ring => Some("Alt+2"),
            Self::Approvals => Some("Alt+3"),
            Self::Chat => Some("Alt+4"),
            Self::Code => Some("Alt+5"),
            Self::Inbox => Some("Alt+6"),
            Self::Mail => Some("Alt+7"),
            Self::Routines => Some("Alt+8"),
            Self::Vault => Some("Alt+9"),
            Self::Settings => Some("Alt+0"),
            _ => None,
        }
    }

    pub const fn is_phase2_live(self) -> bool {
        matches!(self, Self::Cockpit | Self::Ring | Self::Approvals)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum FocusPane {
    #[default]
    Main,
    Rail,
    Inspector,
    Composer,
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub enum ConnectionState {
    #[default]
    Loading,
    Connected,
    Reconnecting {
        attempt: u32,
        next_retry_ms: u64,
        reason: String,
    },
    Disconnected {
        reason: String,
    },
    DaemonDown {
        reason: String,
    },
    Stale {
        age_secs: u64,
    },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StatusSnapshot {
    pub instance_id: Option<String>,
    pub version: Option<String>,
    pub daemon_mode: Option<String>,
    pub model_resident: Option<String>,
    pub vram_used_mb: Option<u64>,
    pub vram_total_mb: Option<u64>,
    pub gpu_queue_depth: Option<usize>,
    pub kb_mode: Option<String>,
    pub sandbox_tier: Option<String>,
    pub net_label: String,
    pub audit_ok: bool,
    pub audit_tampered: bool,
    pub policy_violation: Option<String>,
    pub last_updated_secs: u64,
}

impl Default for StatusSnapshot {
    fn default() -> Self {
        Self {
            instance_id: None,
            version: None,
            daemon_mode: None,
            model_resident: None,
            vram_used_mb: None,
            vram_total_mb: None,
            gpu_queue_depth: None,
            kb_mode: None,
            sandbox_tier: None,
            net_label: "unknown".to_owned(),
            audit_ok: false,
            audit_tampered: false,
            policy_violation: None,
            last_updated_secs: 0,
        }
    }
}

impl StatusSnapshot {
    pub fn from_daemon_status(info: &DaemonStatusInfo) -> Self {
        let (net_label, policy_violation) = match &info.net_status {
            NetStatus::Clean => ("air-gapped".to_owned(), None),
            NetStatus::LanScoped(_) => ("LAN-scoped".to_owned(), None),
            NetStatus::Violation(_) => (
                "VIOLATION".to_owned(),
                Some("VIOLATION".to_owned()),
            ),
            NetStatus::MonitorError(err) => (
                "netmon-err".to_owned(),
                Some(sanitize_terminal_text(err)),
            ),
        };
        Self {
            instance_id: None,
            version: None,
            daemon_mode: None,
            model_resident: info
                .model_resident
                .as_deref()
                .map(sanitize_terminal_text),
            vram_used_mb: info.vram_used_mb,
            vram_total_mb: info.vram_total_mb,
            gpu_queue_depth: Some(info.gpu_queue_depth),
            kb_mode: info.kb_mode.as_deref().map(sanitize_terminal_text),
            sandbox_tier: info.sandbox_tier.as_deref().map(sanitize_terminal_text),
            net_label,
            audit_ok: info.audit_ok,
            audit_tampered: !info.audit_ok,
            policy_violation,
            last_updated_secs: 0,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RingFeedItem {
    pub seq: Option<i64>,
    pub kind: String,
    pub text: String,
    pub is_gap: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PaletteItem {
    pub id: String,
    pub label: String,
    pub category: String,
    pub shortcut: Option<String>,
    pub view: Option<ViewId>,
}

#[derive(Debug, Clone, Default)]
pub struct CommandPaletteState {
    pub open: bool,
    pub query: String,
    pub selected_index: usize,
    pub items: Vec<PaletteItem>,
}

impl CommandPaletteState {
    pub fn with_default_items() -> Self {
        let mut items = Vec::with_capacity(ViewId::ALL.len() + 6);
        for view in ViewId::ALL {
            let shortcut = view
                .alt_shortcut()
                .map(|s| format!("{s} / g {}", view.g_chord()))
                .unwrap_or_else(|| format!("g {}", view.g_chord()));
            items.push(PaletteItem {
                id: format!("view:{}", view.short_label().to_ascii_lowercase()),
                label: view.label().to_owned(),
                category: if view.is_phase2_live() {
                    "View (Live)".to_owned()
                } else {
                    "View".to_owned()
                },
                shortcut: Some(shortcut),
                view: Some(view),
            });
        }
        items.push(PaletteItem {
            id: "theme:cycle".to_owned(),
            label: "Cycle Theme (Dark / Light / High Contrast)".to_owned(),
            category: "Theme".to_owned(),
            shortcut: None,
            view: None,
        });
        items.push(PaletteItem {
            id: "toggle:inspector".to_owned(),
            label: "Toggle Inspector Drawer".to_owned(),
            category: "Layout".to_owned(),
            shortcut: Some("F2".to_owned()),
            view: None,
        });
        items.push(PaletteItem {
            id: "toggle:rail".to_owned(),
            label: "Toggle Nav Rail".to_owned(),
            category: "Layout".to_owned(),
            shortcut: Some("F3".to_owned()),
            view: None,
        });
        items.push(PaletteItem {
            id: "toggle:dive".to_owned(),
            label: "Toggle Dive HUD Overlay".to_owned(),
            category: "Safety".to_owned(),
            shortcut: Some("F4".to_owned()),
            view: None,
        });
        items.push(PaletteItem {
            id: "action:refresh".to_owned(),
            label: "Refresh Status & Approvals".to_owned(),
            category: "Action".to_owned(),
            shortcut: Some("r".to_owned()),
            view: None,
        });
        items.push(PaletteItem {
            id: "action:quit".to_owned(),
            label: "Quit Shell".to_owned(),
            category: "Action".to_owned(),
            shortcut: Some("Ctrl+Q".to_owned()),
            view: None,
        });
        Self {
            open: false,
            query: String::new(),
            selected_index: 0,
            items,
        }
    }

    pub fn open_reset(&mut self) {
        self.open = true;
        self.query.clear();
        self.selected_index = 0;
    }

    pub fn close(&mut self) {
        self.open = false;
        self.query.clear();
        self.selected_index = 0;
    }

    pub fn filtered(&self) -> Vec<&PaletteItem> {
        let needle = self.query.trim().to_ascii_lowercase();
        if needle.is_empty() {
            return self.items.iter().collect();
        }
        self.items
            .iter()
            .filter(|item| {
                fuzzy_subsequence(&needle, &item.label)
                    || fuzzy_subsequence(&needle, &item.category)
                    || fuzzy_subsequence(&needle, &item.id)
            })
            .collect()
    }

    pub fn move_selection(&mut self, delta: isize) {
        let len = self.filtered().len();
        if len == 0 {
            self.selected_index = 0;
            return;
        }
        let max = (len - 1) as isize;
        self.selected_index = (self.selected_index as isize + delta).clamp(0, max) as usize;
    }

    pub fn selected_item(&self) -> Option<&PaletteItem> {
        let list = self.filtered();
        list.get(self.selected_index).copied()
    }
}

fn fuzzy_subsequence(needle_lc: &str, haystack: &str) -> bool {
    let mut chars = needle_lc.chars();
    let Some(mut target) = chars.next() else {
        return true;
    };
    for ch in haystack.chars() {
        if ch.to_ascii_lowercase() == target {
            match chars.next() {
                Some(next) => target = next,
                None => return true,
            }
        }
    }
    false
}

#[derive(Debug, Clone)]
pub struct ShellOptions {
    pub base_url: Option<String>,
    pub token: Option<String>,
    pub port: Option<u16>,
    pub connect_only: bool,
    pub theme: ThemeId,
    pub theme_explicit: bool,
    pub no_color: bool,
    pub no_unicode: bool,
    pub reduced_motion: bool,
    pub bell_on_approval: bool,
    pub dry_run: bool,
    pub bot: Option<String>,
    /// Safe-tier auto-approval only (`--yes`). Never approves `confirm` or `strict`.
    pub auto_approve_safe: bool,
}

impl Default for ShellOptions {
    fn default() -> Self {
        Self {
            base_url: None,
            token: None,
            port: None,
            connect_only: false,
            theme: ThemeId::Dark,
            theme_explicit: false,
            no_color: false,
            no_unicode: false,
            reduced_motion: false,
            bell_on_approval: false,
            dry_run: false,
            bot: None,
            auto_approve_safe: false,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ShellCommand {
    Quit,
    Refresh,
    StartRingRun { prompt: String, dry_run: bool },
    CancelRingRun { run_id: Option<String> },
    ResumeRingRun { run_id: Option<String> },
    Undo { journal_id: Option<String> },
    SubmitApproval(ResolvedApprovalAction),
    SetDryRun(bool),
    SetTheme(ThemeId),
    DiveEmergencyStop,
    RingBell,
}

/// Strictly check whether `url` targets an HTTP/HTTPS loopback host.
/// Rejects userinfo tricks and lookalike domains such as `127.0.0.1.evil.com`.
pub fn is_loopback_url(url: &str) -> bool {
    let Ok(parsed) = reqwest::Url::parse(url.trim()) else {
        return false;
    };
    if !matches!(parsed.scheme(), "http" | "https") {
        return false;
    }
    if !parsed.username().is_empty() || parsed.password().is_some() {
        return false;
    }
    let Some(host) = parsed.host_str() else {
        return false;
    };
    if host.eq_ignore_ascii_case("localhost") {
        return true;
    }
    if let Ok(v4) = host.parse::<Ipv4Addr>() {
        return v4.is_loopback();
    }
    if let Some(inner) = host.strip_prefix('[').and_then(|s| s.strip_suffix(']')) {
        if let Ok(v6) = inner.parse::<Ipv6Addr>() {
            return v6.is_loopback();
        }
    }
    false
}

#[derive(Debug, Clone)]
pub struct ShellState {
    pub active_view: ViewId,
    pub focus: FocusPane,
    pub rail_visible: bool,
    pub inspector_visible: bool,
    pub dive_hud_open: bool,
    pub dive_active: bool,
    pub dive_available: bool,
    pub help_open: bool,
    pub palette: CommandPaletteState,
    pub theme: Theme,
    pub glyphs: GlyphSet,
    pub connection: ConnectionState,
    pub status: StatusSnapshot,
    pub approvals: ApprovalBindingState,
    pub unread_approvals: usize,
    pub bell_on_approval: bool,
    pub active_run_id: Option<String>,
    pub ring_feed: Vec<RingFeedItem>,
    pub ring_scroll: usize,
    pub filter_active: bool,
    pub filter_query: String,
    pub composer: String,
    pub composer_pasted_send_blocked: bool,
    /// Tracks whether any pasted text is currently in the composer so split-paste
    /// sequences (e.g. pasting `/se` then typing `nd`) cannot bypass `/send` gating.
    pub composer_has_paste: bool,
    pub dry_run: bool,
    pub bot: Option<String>,
    pub auto_approve_safe: bool,
    pub banner: Option<(String, bool)>,
    pub pending_g_chord: bool,
    pub last_esc_at: Option<Instant>,
    pub tick: usize,
    pub should_quit: bool,
    pub base_url: Option<String>,
    pub views: ViewsState,
}

impl ShellState {
    pub fn new(opts: ShellOptions, color_mode: ColorMode, unicode: bool) -> Self {
        let effective_color = if opts.no_color {
            ColorMode::NoColor
        } else {
            color_mode
        };
        let effective_unicode = unicode && !opts.no_unicode;
        let dive_available = opts
            .base_url
            .as_deref()
            .map(is_loopback_url)
            .unwrap_or(true);
        Self {
            active_view: ViewId::Cockpit,
            focus: FocusPane::Main,
            rail_visible: true,
            inspector_visible: false,
            dive_hud_open: false,
            dive_active: false,
            dive_available,
            help_open: false,
            palette: CommandPaletteState::with_default_items(),
            theme: Theme::new(opts.theme, effective_color),
            glyphs: GlyphSet::new(effective_unicode, opts.reduced_motion),
            connection: ConnectionState::Loading,
            status: StatusSnapshot::default(),
            approvals: ApprovalBindingState::new(),
            unread_approvals: 0,
            bell_on_approval: opts.bell_on_approval,
            active_run_id: None,
            ring_feed: Vec::new(),
            ring_scroll: 0,
            filter_active: false,
            filter_query: String::new(),
            composer: String::new(),
            composer_pasted_send_blocked: false,
            composer_has_paste: false,
            dry_run: opts.dry_run,
            bot: opts.bot,
            auto_approve_safe: opts.auto_approve_safe,
            banner: None,
            pending_g_chord: false,
            last_esc_at: None,
            tick: 0,
            should_quit: false,
            base_url: opts.base_url,
            views: ViewsState::default(),
        }
    }

    pub fn is_empty_ring(&self) -> bool {
        self.ring_feed.is_empty() && self.active_run_id.is_none()
    }

    pub fn set_theme(&mut self, theme_id: ThemeId) {
        self.theme = Theme::new(theme_id, self.theme.color_mode);
        self.views.ops.theme_label = theme_id.label().to_owned();
    }

    pub fn set_banner(&mut self, text: impl Into<String>, is_error: bool) {
        let clean = sanitize_terminal_text(&text.into());
        self.banner = (!clean.is_empty()).then_some((clean, is_error));
    }

    pub fn push_ring_item(&mut self, mut item: RingFeedItem) {
        item.kind = sanitize_terminal_text(&item.kind);
        item.text = sanitize_terminal_text(&item.text);
        self.ring_feed.push(item);
        if self.ring_feed.len() > MAX_RING_FEED_ITEMS {
            let overflow = self.ring_feed.len() - MAX_RING_FEED_ITEMS;
            self.ring_feed.drain(0..overflow);
        }
    }

    pub fn apply_status(&mut self, snapshot: StatusSnapshot) {
        self.status = snapshot;
        self.connection = ConnectionState::Connected;
    }

    /// Record an incoming approval card without stealing focus or opening a drawer.
    /// Raises the unread badge and optionally emits `RingBell` when unfocused.
    pub fn apply_approval_arrived(&mut self, mut card: BoundApprovalCard) -> Vec<ShellCommand> {
        let unfocused = self.active_view != ViewId::Approvals || self.focus == FocusPane::Composer;
        if self.active_view != ViewId::Approvals {
            card.visible = false;
        }
        self.approvals.upsert_card(card);
        if unfocused {
            self.unread_approvals = self.unread_approvals.saturating_add(1);
            if self.bell_on_approval {
                return vec![ShellCommand::RingBell];
            }
        }
        Vec::new()
    }

    pub fn apply_ring_update(
        &mut self,
        update: &SupervisedUpdate<RingStreamFrameEvent>,
    ) -> Vec<ShellCommand> {
        match update {
            SupervisedUpdate::Event(ev) => {
                self.connection = ConnectionState::Connected;
                if ev.event == "approval_required" {
                    if let Some(card) = BoundApprovalCard::from_ring_event(&ev.data) {
                        self.push_ring_item(RingFeedItem {
                            seq: ev.seq,
                            kind: "approval".to_owned(),
                            text: format!("approval required: {} ({})", card.tool, card.tier.as_str()),
                            is_gap: false,
                        });
                        return self.apply_approval_arrived(card);
                    }
                }
                let text = ev
                    .data
                    .get("delta")
                    .or_else(|| ev.data.get("message"))
                    .or_else(|| ev.data.get("summary"))
                    .or_else(|| ev.data.get("status"))
                    .and_then(|v| v.as_str())
                    .map(str::to_owned)
                    .unwrap_or_else(|| ev.data.to_string());
                self.push_ring_item(RingFeedItem {
                    seq: ev.seq,
                    kind: ev.event.clone(),
                    text,
                    is_gap: false,
                });
                if matches!(ev.event.as_str(), "done" | "error") {
                    self.active_run_id = None;
                }
                Vec::new()
            }
            SupervisedUpdate::Gap {
                expected_after,
                reason,
                ..
            } => {
                self.push_ring_item(RingFeedItem {
                    seq: Some(*expected_after),
                    kind: "gap".to_owned(),
                    text: format!("gap: {reason}"),
                    is_gap: true,
                });
                Vec::new()
            }
            SupervisedUpdate::InstanceReset {
                current_instance_id,
                ..
            } => {
                self.set_banner(
                    format!("daemon restarted (instance {current_instance_id}); stream cursor reset"),
                    false,
                );
                self.push_ring_item(RingFeedItem {
                    seq: None,
                    kind: "status".to_owned(),
                    text: "daemon restarted; re-synced stream".to_owned(),
                    is_gap: true,
                });
                Vec::new()
            }
            SupervisedUpdate::Snapshot(val) => {
                if let Some(status) = val
                    .pointer("/run/status")
                    .or_else(|| val.get("status"))
                    .and_then(|v| v.as_str())
                {
                    self.push_ring_item(RingFeedItem {
                        seq: None,
                        kind: "snapshot".to_owned(),
                        text: format!("run snapshot: {status}"),
                        is_gap: false,
                    });
                    if matches!(status, "completed" | "failed" | "cancelled" | "partial") {
                        self.active_run_id = None;
                    }
                }
                if let Some(apr) = val.get("pending_approval").filter(|v| v.is_object()) {
                    if let Some(card) = BoundApprovalCard::from_ring_event(apr) {
                        return self.apply_approval_arrived(card);
                    }
                }
                Vec::new()
            }
            SupervisedUpdate::Reconnecting {
                attempt,
                delay,
                reason,
            } => {
                self.connection = ConnectionState::Reconnecting {
                    attempt: *attempt,
                    next_retry_ms: delay.as_millis() as u64,
                    reason: sanitize_terminal_text(reason),
                };
                Vec::new()
            }
            SupervisedUpdate::Error { code, message } => {
                let clean = format!("{code}: {message}");
                self.set_banner(clean.clone(), true);
                self.push_ring_item(RingFeedItem {
                    seq: None,
                    kind: "error".to_owned(),
                    text: clean,
                    is_gap: false,
                });
                Vec::new()
            }
            SupervisedUpdate::Closed => {
                self.active_run_id = None;
                Vec::new()
            }
        }
    }

    pub fn handle_key(&mut self, key: KeyEvent) -> Vec<ShellCommand> {
        if key.kind == KeyEventKind::Release {
            return Vec::new();
        }

        let ctrl = key.modifiers.contains(KeyModifiers::CONTROL);
        let alt = key.modifiers.contains(KeyModifiers::ALT);

        // Global quit shortcuts.
        if ctrl && matches!(key.code, KeyCode::Char('c') | KeyCode::Char('C') | KeyCode::Char('q') | KeyCode::Char('Q')) {
            self.should_quit = true;
            return vec![ShellCommand::Quit];
        }

        // Dive Esc Esc emergency stop — strictly exclusive when `dive_active`.
        if key.code == KeyCode::Esc && self.dive_active {
            if self
                .last_esc_at
                .is_some_and(|t| t.elapsed() <= DIVE_ESC_ESC_WINDOW)
            {
                self.last_esc_at = None;
                self.set_banner("Dive emergency stop triggered", true);
                return vec![ShellCommand::DiveEmergencyStop];
            }
            self.last_esc_at = Some(Instant::now());
            return Vec::new();
        } else if key.code != KeyCode::Esc {
            self.last_esc_at = None;
        }

        // Command palette toggle.
        if ctrl && matches!(key.code, KeyCode::Char('k') | KeyCode::Char('K')) {
            self.pending_g_chord = false;
            if self.palette.open {
                self.palette.close();
            } else {
                self.palette.open_reset();
            }
            return Vec::new();
        }

        // Function keys work anywhere.
        match key.code {
            KeyCode::F(2) => {
                self.pending_g_chord = false;
                self.inspector_visible = !self.inspector_visible;
                if !self.inspector_visible && self.focus == FocusPane::Inspector {
                    self.focus = FocusPane::Main;
                }
                return Vec::new();
            }
            KeyCode::F(3) => {
                self.pending_g_chord = false;
                self.rail_visible = !self.rail_visible;
                if !self.rail_visible && self.focus == FocusPane::Rail {
                    self.focus = FocusPane::Main;
                }
                return Vec::new();
            }
            KeyCode::F(4) => {
                self.pending_g_chord = false;
                self.dive_hud_open = !self.dive_hud_open;
                if self.dive_hud_open && !self.dive_available {
                    self.set_banner("Dive HUD unavailable (loopback-only)", false);
                }
                return Vec::new();
            }
            _ => {}
        }

        // Cancel active Ring run.
        if ctrl && matches!(key.code, KeyCode::Char('x') | KeyCode::Char('X')) {
            return vec![ShellCommand::CancelRingRun {
                run_id: self.active_run_id.clone(),
            }];
        }

        // Palette modal takes priority over view-level hotkeys (including Ctrl+Y/N and Alt jumps).
        if self.palette.open {
            match key.code {
                KeyCode::Esc => self.palette.close(),
                KeyCode::Up => self.palette.move_selection(-1),
                KeyCode::Down => self.palette.move_selection(1),
                KeyCode::Enter => return self.execute_palette_selection(),
                KeyCode::Backspace => {
                    self.palette.query.pop();
                    self.palette.selected_index = 0;
                }
                KeyCode::Char(ch) if !ctrl && !alt => {
                    self.palette.query.push(ch);
                    self.palette.selected_index = 0;
                }
                _ => {}
            }
            return Vec::new();
        }

        // Help modal input (blocks view-level hotkeys while open).
        if self.help_open {
            if matches!(
                key.code,
                KeyCode::Esc | KeyCode::Char('?') | KeyCode::Char('q')
            ) {
                self.help_open = false;
            }
            return Vec::new();
        }

        // Bound approval hotkeys (focused + visible card only; blocked under modals).
        if ctrl && matches!(key.code, KeyCode::Char('y') | KeyCode::Char('Y')) {
            return match self.approvals.resolve_hotkey(true) {
                Ok(action) => vec![ShellCommand::SubmitApproval(action)],
                Err(msg) => {
                    self.set_banner(msg, true);
                    Vec::new()
                }
            };
        }
        if ctrl && matches!(key.code, KeyCode::Char('n') | KeyCode::Char('N')) {
            return match self.approvals.resolve_hotkey(false) {
                Ok(action) => vec![ShellCommand::SubmitApproval(action)],
                Err(msg) => {
                    self.set_banner(msg, true);
                    Vec::new()
                }
            };
        }

        // Alt+1..0 quick view jumps.
        if alt && !ctrl {
            if let KeyCode::Char(ch) = key.code {
                if let Some(view) = ViewId::from_alt_digit(ch) {
                    self.pending_g_chord = false;
                    self.switch_view(view);
                    return Vec::new();
                }
            }
        }

        // Pane focus cycling.
        if key.code == KeyCode::Tab {
            self.pending_g_chord = false;
            self.cycle_focus(true);
            return Vec::new();
        }
        if key.code == KeyCode::BackTab {
            self.pending_g_chord = false;
            self.cycle_focus(false);
            return Vec::new();
        }

        // Pending `g` navigation chord.
        if self.pending_g_chord {
            self.pending_g_chord = false;
            if key.code == KeyCode::Esc {
                return Vec::new();
            }
            if let KeyCode::Char(ch) = key.code {
                if !ctrl && !alt {
                    if let Some(view) = ViewId::from_g_chord(ch) {
                        self.switch_view(view);
                        return Vec::new();
                    }
                }
            }
        }

        // Typing inside composer.
        if self.focus == FocusPane::Composer {
            match key.code {
                KeyCode::Esc => {
                    self.focus = FocusPane::Main;
                }
                KeyCode::Enter => return self.submit_composer(),
                KeyCode::Backspace => {
                    self.composer.pop();
                    if self.composer.is_empty() {
                        self.composer_pasted_send_blocked = false;
                        self.composer_has_paste = false;
                    }
                }
                KeyCode::Char(ch) if !ctrl && !alt => {
                    self.composer.push(ch);
                }
                _ => {}
            }
            return Vec::new();
        }

        // Typing inside filter bar.
        if self.filter_active {
            match key.code {
                KeyCode::Esc | KeyCode::Enter => {
                    self.filter_active = false;
                }
                KeyCode::Backspace => {
                    self.filter_query.pop();
                }
                KeyCode::Char(ch) if !ctrl && !alt => {
                    self.filter_query.push(ch);
                }
                _ => {}
            }
            return Vec::new();
        }

        // Normal-mode bindings.
        match key.code {
            KeyCode::Char('\\') if !ctrl && !alt => {
                self.inspector_visible = !self.inspector_visible;
                if !self.inspector_visible && self.focus == FocusPane::Inspector {
                    self.focus = FocusPane::Main;
                }
            }
            KeyCode::Char('g') if !ctrl && !alt => {
                self.pending_g_chord = true;
            }
            KeyCode::Char(':') if !ctrl && !alt => {
                self.focus = FocusPane::Composer;
            }
            KeyCode::Char('/') if !ctrl && !alt => {
                self.filter_active = true;
            }
            KeyCode::Char('r') if !ctrl && !alt => {
                return vec![ShellCommand::Refresh];
            }
            KeyCode::Char('?') if !ctrl && !alt => {
                self.help_open = true;
            }
            KeyCode::Char('j') | KeyCode::Down if !ctrl && !alt => {
                if self.active_view == ViewId::Approvals {
                    self.approvals.move_focus(1);
                } else if !self.views.move_selection(self.active_view, 1) {
                    self.ring_scroll = self.ring_scroll.saturating_add(1);
                }
            }
            KeyCode::Char('k') | KeyCode::Up if !ctrl && !alt => {
                if self.active_view == ViewId::Approvals {
                    self.approvals.move_focus(-1);
                } else if !self.views.move_selection(self.active_view, -1) {
                    self.ring_scroll = self.ring_scroll.saturating_sub(1);
                }
            }
            KeyCode::Char(']') if !ctrl && !alt && self.active_view == ViewId::Vault => {
                self.views.vault.next_tab();
            }
            KeyCode::Char('[') if !ctrl && !alt && self.active_view == ViewId::Vault => {
                self.views.vault.prev_tab();
            }
            KeyCode::Esc => {
                self.banner = None;
            }
            _ => {}
        }

        Vec::new()
    }

    pub fn handle_paste(&mut self, raw: &str) -> Vec<ShellCommand> {
        let lower_raw = raw.to_ascii_lowercase();
        let combined_has_send = !self.palette.open
            && format!("{}{}", self.composer, raw)
                .to_ascii_lowercase()
                .contains("/send");
        if lower_raw.contains("/send") || combined_has_send {
            self.composer_pasted_send_blocked = true;
            self.composer_has_paste = true;
            self.set_banner("pasted /send is blocked; type /send manually", true);
            return Vec::new();
        }
        let clean = sanitize_terminal_text(raw);
        if self.palette.open {
            self.palette.query.push_str(&clean);
            self.palette.selected_index = 0;
        } else {
            if !clean.is_empty() {
                self.composer_has_paste = true;
            }
            self.composer.push_str(&clean);
        }
        Vec::new()
    }

    pub fn execute_palette_selection(&mut self) -> Vec<ShellCommand> {
        let Some(item) = self.palette.selected_item().cloned() else {
            self.palette.close();
            return Vec::new();
        };
        self.palette.close();
        if let Some(view) = item.view {
            self.switch_view(view);
            return Vec::new();
        }
        match item.id.as_str() {
            "theme:cycle" => {
                let next = self.theme.id.next();
                self.set_theme(next);
                vec![ShellCommand::SetTheme(next)]
            }
            "toggle:inspector" => {
                self.inspector_visible = !self.inspector_visible;
                Vec::new()
            }
            "toggle:rail" => {
                self.rail_visible = !self.rail_visible;
                Vec::new()
            }
            "toggle:dive" => {
                self.dive_hud_open = !self.dive_hud_open;
                if self.dive_hud_open && !self.dive_available {
                    self.set_banner("Dive HUD unavailable (loopback-only)", false);
                }
                Vec::new()
            }
            "action:refresh" => vec![ShellCommand::Refresh],
            "action:quit" => {
                self.should_quit = true;
                vec![ShellCommand::Quit]
            }
            _ => Vec::new(),
        }
    }

    pub fn submit_composer(&mut self) -> Vec<ShellCommand> {
        let raw = std::mem::take(&mut self.composer);
        let pasted_blocked = std::mem::take(&mut self.composer_pasted_send_blocked);
        let had_paste = std::mem::take(&mut self.composer_has_paste);
        let trimmed = raw.trim();
        if trimmed.is_empty() {
            return Vec::new();
        }

        let strip_cmd = |cmd: &str| -> Option<&str> {
            if trimmed == cmd {
                Some("")
            } else {
                trimmed
                    .strip_prefix(cmd)
                    .filter(|rest| rest.starts_with(char::is_whitespace))
                    .map(str::trim)
            }
        };

        if strip_cmd("/send").is_some() {
            return match self
                .approvals
                .resolve_send_command(trimmed, pasted_blocked || had_paste)
            {
                SendCommandDecision::Approve(action) => vec![ShellCommand::SubmitApproval(action)],
                SendCommandDecision::Rejected(reason) => {
                    self.set_banner(reason, true);
                    Vec::new()
                }
            };
        }

        if let Some(prompt) = strip_cmd("/ring") {
            if prompt.is_empty() {
                self.set_banner("usage: /ring <prompt>", true);
                return Vec::new();
            }
            return vec![ShellCommand::StartRingRun {
                prompt: prompt.to_owned(),
                dry_run: self.dry_run,
            }];
        }

        if let Some(id) = strip_cmd("/undo") {
            let journal_id = (!id.is_empty()).then(|| id.to_owned());
            return vec![ShellCommand::Undo { journal_id }];
        }

        if let Some(id) = strip_cmd("/resume") {
            let run_id = (!id.is_empty()).then(|| id.to_owned());
            return vec![ShellCommand::ResumeRingRun { run_id }];
        }

        if let Some(arg) = strip_cmd("/dry") {
            return match arg.to_ascii_lowercase().as_str() {
                "on" => {
                    self.dry_run = true;
                    vec![ShellCommand::SetDryRun(true)]
                }
                "off" => {
                    self.dry_run = false;
                    vec![ShellCommand::SetDryRun(false)]
                }
                _ => {
                    self.set_banner("usage: /dry on|off", true);
                    Vec::new()
                }
            };
        }

        if let Some(arg) = strip_cmd("/theme") {
            return match ThemeId::parse(arg) {
                Some(id) => {
                    self.set_theme(id);
                    vec![ShellCommand::SetTheme(id)]
                }
                None => {
                    self.set_banner("usage: /theme dark|light|high-contrast", true);
                    Vec::new()
                }
            };
        }

        if trimmed == "/quit" || trimmed == "/exit" {
            self.should_quit = true;
            return vec![ShellCommand::Quit];
        }

        vec![ShellCommand::StartRingRun {
            prompt: trimmed.to_owned(),
            dry_run: self.dry_run,
        }]
    }

    fn switch_view(&mut self, view: ViewId) {
        self.active_view = view;
        if view == ViewId::Approvals {
            self.unread_approvals = 0;
            let visible_ids: Vec<String> = self
                .approvals
                .cards
                .iter()
                .map(|c| c.approval_id.clone())
                .collect();
            self.approvals.set_visible_flags(&visible_ids);
        } else {
            self.approvals.set_visible_flags(&[]);
        }
    }

    fn cycle_focus(&mut self, forward: bool) {
        let mut panes = Vec::with_capacity(4);
        panes.push(FocusPane::Main);
        if self.inspector_visible {
            panes.push(FocusPane::Inspector);
        }
        panes.push(FocusPane::Composer);
        if self.rail_visible {
            panes.push(FocusPane::Rail);
        }
        let pos = panes.iter().position(|&p| p == self.focus).unwrap_or(0);
        let next = if forward {
            (pos + 1) % panes.len()
        } else {
            (pos + panes.len() - 1) % panes.len()
        };
        self.focus = panes[next];
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use sovereign_types::ApprovalRequest;

    fn key(code: KeyCode) -> KeyEvent {
        KeyEvent::new(code, KeyModifiers::NONE)
    }

    fn ctrl(ch: char) -> KeyEvent {
        KeyEvent::new(KeyCode::Char(ch), KeyModifiers::CONTROL)
    }

    fn alt(ch: char) -> KeyEvent {
        KeyEvent::new(KeyCode::Char(ch), KeyModifiers::ALT)
    }

    #[test]
    fn loopback_url_parsing_is_strict() {
        assert!(is_loopback_url("http://127.0.0.1:8080"));
        assert!(is_loopback_url("https://localhost:8443/api"));
        assert!(is_loopback_url("http://[::1]:9000"));
        assert!(is_loopback_url("http://127.0.0.2:7777"));

        assert!(!is_loopback_url("http://127.0.0.1.evil.com"));
        assert!(!is_loopback_url("http://localhost.evil.com:8080"));
        assert!(!is_loopback_url("http://127.0.0.1@evil.com:8080"));
        assert!(!is_loopback_url("http://192.168.1.10:8080"));
        assert!(!is_loopback_url("file:///etc/passwd"));
        assert!(!is_loopback_url("not a url"));
    }

    #[test]
    fn paste_blocks_send_command_case_insensitively() {
        let mut st = ShellState::new(ShellOptions::default(), ColorMode::TrueColor, true);
        st.focus = FocusPane::Composer;
        st.handle_paste("hello /SeNd");
        assert!(st.composer.is_empty());
        assert!(st.composer_pasted_send_blocked);
        assert!(st.banner.as_ref().is_some_and(|(_, err)| *err));

        st.handle_paste("safe\x1b[31m text");
        assert_eq!(st.composer, "safe text");
    }

    #[test]
    fn navigation_chords_alt_digits_and_typing_guards() {
        let mut st = ShellState::new(ShellOptions::default(), ColorMode::TrueColor, true);
        st.handle_key(alt('2'));
        assert_eq!(st.active_view, ViewId::Ring);

        st.handle_key(key(KeyCode::Char('g')));
        st.handle_key(key(KeyCode::Char('q')));
        assert_eq!(st.active_view, ViewId::Approvals);

        // `\` toggles inspector in normal mode, NOT while typing in composer.
        st.handle_key(key(KeyCode::Char('\\')));
        assert!(st.inspector_visible);
        st.handle_key(key(KeyCode::Char(':')));
        assert_eq!(st.focus, FocusPane::Composer);
        st.handle_key(key(KeyCode::Char('\\')));
        assert!(st.inspector_visible);
        assert_eq!(st.composer, "\\");

        // Release events are ignored.
        let mut rel = ctrl('q');
        rel.kind = KeyEventKind::Release;
        assert!(st.handle_key(rel).is_empty());
        assert!(!st.should_quit);
    }

    #[test]
    fn esc_esc_triggers_dive_stop_only_when_dive_active() {
        let mut st = ShellState::new(ShellOptions::default(), ColorMode::TrueColor, true);
        assert!(st.handle_key(key(KeyCode::Esc)).is_empty());
        assert!(st.handle_key(key(KeyCode::Esc)).is_empty());

        st.dive_active = true;
        assert!(st.handle_key(key(KeyCode::Esc)).is_empty());
        assert_eq!(
            st.handle_key(key(KeyCode::Esc)),
            vec![ShellCommand::DiveEmergencyStop]
        );
    }

    #[test]
    fn approval_arrival_never_steals_focus_and_raises_badge() {
        let opts = ShellOptions {
            bell_on_approval: true,
            ..ShellOptions::default()
        };
        let mut st = ShellState::new(opts, ColorMode::TrueColor, true);
        st.active_view = ViewId::Ring;
        st.focus = FocusPane::Composer;

        let card = BoundApprovalCard::from_request(&ApprovalRequest {
            id: "ap-1".to_owned(),
            tool: "file_list".to_owned(),
            risk: "low".to_owned(),
            args: json!({ "tier": "safe" }),
        });
        let cmds = st.apply_approval_arrived(card);
        assert_eq!(cmds, vec![ShellCommand::RingBell]);
        assert_eq!(st.active_view, ViewId::Ring);
        assert_eq!(st.focus, FocusPane::Composer);
        assert_eq!(st.unread_approvals, 1);
        assert!(!st.inspector_visible);
        assert!(!st.approvals.cards[0].visible);
    }

    #[test]
    fn all_19_views_have_unique_g_chords_and_phase2_flags() {
        let mut seen = std::collections::HashSet::new();
        for view in ViewId::ALL {
            assert!(seen.insert(view.g_chord()), "duplicate g chord for {view:?}");
            assert_eq!(ViewId::from_g_chord(view.g_chord()), Some(view));
        }
        assert!(ViewId::Cockpit.is_phase2_live());
        assert!(ViewId::Ring.is_phase2_live());
        assert!(ViewId::Approvals.is_phase2_live());
        assert!(!ViewId::Vault.is_phase2_live());
    }
}
