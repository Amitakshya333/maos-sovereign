use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

/// Maximum `wait` duration permitted by the Dive v1 grammar (PLAN §3.2).
pub const MAX_WAIT_MS: u64 = 5_000;

/// Maximum commands executed from a single model reply (PLAN §3.2).
pub const MAX_COMMANDS_PER_REPLY: usize = 6;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ClickButton {
    Left,
    Right,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ScrollDir {
    Up,
    Down,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum ScrollTarget {
    Element { id: u32 },
    Point { x: i32, y: i32 },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum OpenTarget {
    /// Application name resolved from the Start-menu index (never via shell).
    App { name: String },
    /// `http://` or `https://` URL only; other schemes are rejected.
    Url { url: String },
}

/// Typed representation of the frozen PLAN §3.2 line grammar.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "verb", rename_all = "snake_case")]
pub enum Command {
    /// `press #N`
    Press { target_el: u32 },
    /// `type #N "text"`
    TypeEl { target_el: u32, text: String },
    /// `focus #N`
    Focus { target_el: u32 },
    /// `click X Y [right|double]` (Drive mode only)
    Click {
        x: i32,
        y: i32,
        button: ClickButton,
        double: bool,
    },
    /// `type "text"` (into the focused field; Drive mode only)
    TypeText { text: String },
    /// `key KEY[+KEY]` (e.g. `key ctrl+s`)
    Key { keys: Vec<String> },
    /// `scroll (#N|X Y) up|down N`
    Scroll {
        target: ScrollTarget,
        direction: ScrollDir,
        amount: u32,
    },
    /// `open "App" | open "https://..."`
    Open { target: OpenTarget },
    /// `wait MS` (≤ 5000)
    Wait { ms: u64 },
    /// `inspect X Y W H`
    Inspect { x: i32, y: i32, w: i32, h: i32 },
    /// `ask "question"`
    Ask { question: String },
    /// `say "text"`
    Say { text: String },
    /// `done "summary"`
    Done { summary: String },
    /// `fail "reason"`
    Fail { reason: String },
}

impl Command {
    pub fn verb_name(&self) -> &'static str {
        match self {
            Command::Press { .. } => "press",
            Command::TypeEl { .. } => "type_el",
            Command::Focus { .. } => "focus",
            Command::Click { .. } => "click",
            Command::TypeText { .. } => "type",
            Command::Key { .. } => "key",
            Command::Scroll { .. } => "scroll",
            Command::Open { .. } => "open",
            Command::Wait { .. } => "wait",
            Command::Inspect { .. } => "inspect",
            Command::Ask { .. } => "ask",
            Command::Say { .. } => "say",
            Command::Done { .. } => "done",
            Command::Fail { .. } => "fail",
        }
    }

    /// Returns `true` for OS verbs dispatched to [`crate::Desktop::act`].
    /// Loop-control verbs (`wait`, `inspect`, `ask`, `say`, `done`, `fail`)
    /// are handled by the Dive loop and must return `DiveError::InvalidCommand`
    /// if passed to `Desktop::act`.
    pub fn is_os_verb(&self) -> bool {
        matches!(
            self,
            Command::Press { .. }
                | Command::TypeEl { .. }
                | Command::Focus { .. }
                | Command::Click { .. }
                | Command::TypeText { .. }
                | Command::Key { .. }
                | Command::Scroll { .. }
                | Command::Open { .. }
        )
    }

    /// Returns `true` for commands that may mutate application or OS state.
    pub fn is_mutating(&self) -> bool {
        self.is_os_verb()
    }

    /// Returns `(byte_len, lowercase_sha256_hex)` for commands carrying typed
    /// text so audit logs never persist raw keystrokes (PLAN §4, R10).
    pub fn typed_text_digest(&self) -> Option<(usize, String)> {
        let text = match self {
            Command::TypeEl { text, .. } | Command::TypeText { text } => text.as_str(),
            _ => return None,
        };
        let mut hasher = Sha256::new();
        hasher.update(text.as_bytes());
        Some((text.len(), hex::encode(hasher.finalize())))
    }

    /// Returns the `#N` element ID targeted directly by this command, if any.
    pub fn element_id(&self) -> Option<u32> {
        match self {
            Command::Press { target_el }
            | Command::TypeEl { target_el, .. }
            | Command::Focus { target_el } => Some(*target_el),
            Command::Scroll {
                target: ScrollTarget::Element { id },
                ..
            } => Some(*id),
            _ => None,
        }
    }
}
