//! Messages, keys, overlays, actions, and background effects for the MAOS desk TUI.

use super::dive;
use super::rooms;
use crate::tui::shell::approval_card::ResolvedApprovalAction;
use crate::tui::shell::state::StatusSnapshot;
use crate::tui::shell::theme::ThemeId;
use crossterm::event::{KeyCode, KeyEvent, KeyEventKind, KeyModifiers};
use sovereign_types::NetStatus;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub enum Room {
    #[default]
    Home,
    Team,
    Code,
    Inbox,
    Routines,
    Library,
    System,
}

impl Room {
    pub const ALL: [Room; 7] = [
        Room::Home,
        Room::Team,
        Room::Code,
        Room::Inbox,
        Room::Routines,
        Room::Library,
        Room::System,
    ];

    pub const TOP: [Room; 6] = [
        Room::Team,
        Room::Code,
        Room::Inbox,
        Room::Routines,
        Room::Library,
        Room::System,
    ];

    pub const fn idx(self) -> usize {
        match self {
            Room::Home => 0,
            Room::Team => 1,
            Room::Code => 2,
            Room::Inbox => 3,
            Room::Routines => 4,
            Room::Library => 5,
            Room::System => 6,
        }
    }

    pub const fn label(self) -> &'static str {
        match self {
            Room::Home => "Home",
            Room::Team => "Team",
            Room::Code => "Code",
            Room::Inbox => "Inbox",
            Room::Routines => "Routines",
            Room::Library => "Library",
            Room::System => "System",
        }
    }

    pub const fn tabs(self) -> &'static [&'static str] {
        match self {
            Room::Inbox => &["Queue", "Mail", "Contacts"],
            Room::Library => &["Vault", "Files", "Evidence", "Memory"],
            Room::System => &["Overview", "Models", "Activity", "Settings"],
            Room::Routines => &["Week", "List"],
            Room::Home | Room::Team | Room::Code => &[],
        }
    }

    pub fn step(self, delta: isize) -> Self {
        let len = Self::ALL.len() as isize;
        let next = (self.idx() as isize + delta).rem_euclid(len) as usize;
        Self::ALL[next]
    }

    pub const fn from_alt_digit(digit: char) -> Option<Self> {
        match digit {
            '0' => Some(Room::Home),
            '1' => Some(Room::Team),
            '2' => Some(Room::Code),
            '3' => Some(Room::Inbox),
            '4' => Some(Room::Routines),
            '5' => Some(Room::Library),
            '6' => Some(Room::System),
            _ => None,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Key {
    Char(char),
    Enter,
    NewLine,
    Tab,
    BackTab,
    Esc,
    Backspace,
    Delete,
    DeleteWord,
    Up,
    Down,
    Left,
    Right,
    Home,
    End,
    PgUp,
    PgDn,
    Ctrl(char),
    CtrlUp,
    CtrlDown,
    CtrlLeft,
    AltUp,
    AltDown,
    Alt(char),
    F(u8),
}

/// Convert a crossterm `KeyEvent` to a desk `Key`.
/// Drops `Release` events and maps AltGr (`Ctrl+Alt+Char`) to `Key::Char`.
pub fn key_from(ev: &KeyEvent) -> Option<Key> {
    if ev.kind == KeyEventKind::Release {
        return None;
    }
    let ctrl = ev.modifiers.contains(KeyModifiers::CONTROL);
    let alt = ev.modifiers.contains(KeyModifiers::ALT);
    let shift = ev.modifiers.contains(KeyModifiers::SHIFT);

    match ev.code {
        KeyCode::Char(ch) => {
            if ctrl && alt {
                return Some(Key::Char(ch));
            }
            if ctrl {
                let lower = ch.to_ascii_lowercase();
                if lower == 'j' {
                    return Some(Key::NewLine);
                }
                if matches!(lower, 'w' | 'h') {
                    return Some(Key::DeleteWord);
                }
                if lower == '\\' || lower == '4' {
                    return Some(Key::Ctrl('\\'));
                }
                return Some(Key::Ctrl(lower));
            }
            if alt {
                return Some(Key::Alt(ch.to_ascii_lowercase()));
            }
            Some(Key::Char(ch))
        }
        KeyCode::Enter => {
            if shift || alt {
                Some(Key::NewLine)
            } else {
                Some(Key::Enter)
            }
        }
        KeyCode::Tab => {
            if shift {
                Some(Key::BackTab)
            } else {
                Some(Key::Tab)
            }
        }
        KeyCode::BackTab => Some(Key::BackTab),
        KeyCode::Esc => Some(Key::Esc),
        KeyCode::Backspace => {
            if ctrl || alt {
                Some(Key::DeleteWord)
            } else {
                Some(Key::Backspace)
            }
        }
        KeyCode::Delete => Some(Key::Delete),
        KeyCode::Up => {
            if ctrl {
                Some(Key::CtrlUp)
            } else if alt {
                Some(Key::AltUp)
            } else {
                Some(Key::Up)
            }
        }
        KeyCode::Down => {
            if ctrl {
                Some(Key::CtrlDown)
            } else if alt {
                Some(Key::AltDown)
            } else {
                Some(Key::Down)
            }
        }
        KeyCode::Left => {
            if ctrl {
                Some(Key::CtrlLeft)
            } else {
                Some(Key::Left)
            }
        }
        KeyCode::Right => Some(Key::Right),
        KeyCode::Home => Some(Key::Home),
        KeyCode::End => Some(Key::End),
        KeyCode::PageUp => Some(Key::PgUp),
        KeyCode::PageDown => Some(Key::PgDn),
        KeyCode::F(n) => Some(Key::F(n)),
        _ => None,
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Overlay {
    Search,
    Models,
    Help,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Tone {
    Ok,
    Warn,
    Info,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Toast {
    pub text: String,
    pub tone: Tone,
    pub at: f64,
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Draft {
    pub text: String,
    pub cur: usize,
    pub pasted: bool,
    pub completed: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PopupItem {
    pub who: Option<String>,
    pub a: String,
    pub b: String,
    pub put: String,
    pub completes_send: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Popup {
    pub items: Vec<PopupItem>,
}

#[derive(Debug, Clone, PartialEq)]
pub enum Decision {
    Approval {
        action: ResolvedApprovalAction,
        label: String,
        edits: Option<serde_json::Value>,
        exclude_ops: Vec<u32>,
    },
    DismissMessage {
        item_id: String,
    },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Act {
    Go(Room),
    Tab(Room, usize),
    Talk(String),
    Open(Overlay),
    CloseOverlay,
    PickResult(usize),
    PickPopup(usize),
    Allow,
    Deny,
    SayTypeSend,
    ScrollTo(i32),
    ScrollEnd,
    Poke(String),
    Select(usize),
    OpenAsk(String),
    OpenDive,
    Nothing,
    Home(rooms::home::Act),
    Team(rooms::team::Act),
    Code(rooms::code::Act),
    Inbox(rooms::inbox::Act),
    Library(rooms::library::Act),
    Routines(rooms::routines::Act),
    System(rooms::system::Act),
    Dive(dive::Act),
}

#[derive(Debug, Clone)]
pub enum Fx {
    Core(CoreFx),
    Team(rooms::team::Fx),
    Code(rooms::code::Fx),
    Inbox(rooms::inbox::Fx),
    Library(rooms::library::Fx),
    Routines(rooms::routines::Fx),
    System(rooms::system::Fx),
    Dive(dive::Fx),
}

#[derive(Debug, Clone)]
pub enum CoreFx {
    Refresh,
    RefreshSlow,
    Decide(Decision),
    SaveTheme(ThemeId),
    SavePref(&'static str, String),
    Undo,
    CancelRun(String),
    CheckAudit,
    Bell,
}

#[derive(Debug, Clone)]
pub struct FastPollData {
    pub health_ok: bool,
    pub health_err: Option<String>,
    pub status: Option<StatusSnapshot>,
    pub net: Option<NetStatus>,
    pub approvals: Option<Vec<sovereign_types::ApprovalRequest>>,
    pub inbox_items: Option<Vec<super::rows::InboxRow>>,
    pub runs: Option<Vec<super::rows::RunRow>>,
    pub err: Option<String>,
}

#[derive(Debug, Clone)]
pub struct SlowPollData {
    pub ring_on: Option<bool>,
    pub dive_enabled: Option<bool>,
    pub bots: Option<Vec<super::rows::Mate>>,
    pub threads: Option<Vec<super::rows::ThreadRow>>,
    pub routines: Option<Vec<super::rows::RoutineRow>>,
    pub models: Option<Vec<super::rows::ModelRow>>,
    pub resident_model: Option<String>,
    pub files: Option<Vec<super::rows::FileRow>>,
    pub err: Option<String>,
}

#[derive(Debug, Clone)]
pub enum CoreMsg {
    Fast(Box<FastPollData>),
    Slow(Box<SlowPollData>),
    Connected {
        base_url: String,
        local: bool,
    },
    ConnectFailed(String),
    DecisionFinished {
        id: String,
        allow: bool,
        result: Result<(), String>,
    },
    AuditChecked {
        ok: bool,
        events: u64,
        err: Option<String>,
    },
}

#[derive(Debug, Clone)]
pub enum Msg {
    Core(CoreMsg),
    Team(rooms::team::Msg),
    Code(rooms::code::Msg),
    Inbox(rooms::inbox::Msg),
    Library(rooms::library::Msg),
    Routines(rooms::routines::Msg),
    System(rooms::system::Msg),
    Dive(dive::Msg),
    Toast(Tone, String),
}
