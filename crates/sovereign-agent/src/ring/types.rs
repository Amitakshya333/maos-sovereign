use serde::{Deserialize, Deserializer, Serialize, Serializer};
use std::collections::BTreeMap;
use std::fmt;
use uuid::Uuid;

/// Standard Ring error carrying a CONTRACTS C12 error code.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RingError {
    pub code: &'static str,
    pub message: String,
}

impl RingError {
    pub fn new(code: &'static str, message: impl Into<String>) -> Self {
        Self {
            code,
            message: message.into(),
        }
    }

    pub fn invalid_input(message: impl Into<String>) -> Self {
        Self::new("invalid_input", message)
    }

    pub fn root_unavailable(message: impl Into<String>) -> Self {
        Self::new("root_unavailable", message)
    }

    pub fn policy_denied(message: impl Into<String>) -> Self {
        Self::new("policy_denied", message)
    }

    pub fn pin_violation(message: impl Into<String>) -> Self {
        Self::new("pin_violation", message)
    }

    pub fn io(message: impl Into<String>) -> Self {
        Self::new("io_error", message)
    }

    pub fn internal(message: impl Into<String>) -> Self {
        Self::new("internal", message)
    }

    pub fn not_found(code: &'static str, message: impl Into<String>) -> Self {
        Self::new(code, message)
    }

    pub fn to_sovereign_error(&self) -> sovereign_types::SovereignError {
        use sovereign_types::SovereignError;
        let msg = format!("{}: {}", self.code, self.message);
        match self.code {
            "invalid_input" | "root_unavailable" | "conflict_changed" | "undo_conflict" => {
                SovereignError::InvalidInput(msg)
            }
            "policy_denied" | "pin_violation" | "mail_policy" => SovereignError::PolicyDenied(msg),
            "unavailable" | "mail_unavailable" | "ring_disabled" => {
                SovereignError::Unavailable(msg)
            }
            "timeout" | "approval_timeout" => SovereignError::Timeout(msg),
            "io_error" => SovereignError::Io(msg),
            _ => SovereignError::Internal(msg),
        }
    }
}

impl fmt::Display for RingError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}: {}", self.code, self.message)
    }
}

impl std::error::Error for RingError {}

impl From<sovereign_types::SovereignError> for RingError {
    fn from(err: sovereign_types::SovereignError) -> Self {
        use sovereign_types::SovereignError;
        match err {
            SovereignError::Unavailable(m) => Self::new("unavailable", m),
            SovereignError::Io(m) => Self::new("io_error", m),
            SovereignError::InvalidInput(m) => Self::new("invalid_input", m),
            SovereignError::PolicyDenied(m) => Self::new("policy_denied", m),
            SovereignError::PermissionDenied(m) => Self::new("permission_denied", m),
            SovereignError::Timeout(m) => Self::new("timeout", m),
            SovereignError::Internal(m) => Self::new("internal", m),
        }
    }
}

pub type RingResult<T> = std::result::Result<T, RingError>;

pub fn generate_prefixed_id(prefix: &str, hex_len: usize) -> String {
    let raw = Uuid::new_v4().simple().to_string();
    let take = hex_len.min(raw.len());
    format!("{prefix}{}", &raw[..take])
}

macro_rules! id_newtype {
    ($name:ident, $prefix:literal, $len:expr) => {
        #[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
        #[serde(transparent)]
        pub struct $name(pub String);

        impl $name {
            pub fn new() -> Self {
                Self(generate_prefixed_id($prefix, $len))
            }

            pub fn from_raw(s: impl Into<String>) -> Self {
                Self(s.into())
            }

            pub fn as_str(&self) -> &str {
                &self.0
            }
        }

        impl Default for $name {
            fn default() -> Self {
                Self::new()
            }
        }

        impl fmt::Display for $name {
            fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                f.write_str(&self.0)
            }
        }
    };
}

id_newtype!(RunId, "rr_", 12);
id_newtype!(PlanId, "pln_", 12);
id_newtype!(ApprovalId, "apr_", 10);
id_newtype!(JournalId, "jr_", 12);
id_newtype!(DraftId, "dr_", 10);
id_newtype!(DelegationId, "dg_", 8);

/// Validated virtual path `<root>:/<relative path with forward slashes>`.
/// Never holds an absolute host path.
#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct VPath(String);

pub(crate) const RESERVED_WINDOWS_NAMES: &[&str] = &[
    "CON", "PRN", "AUX", "NUL", "COM1", "COM2", "COM3", "COM4", "COM5", "COM6", "COM7", "COM8",
    "COM9", "LPT1", "LPT2", "LPT3", "LPT4", "LPT5", "LPT6", "LPT7", "LPT8", "LPT9",
];

impl VPath {
    /// Validate and normalize C2 virtual path syntax without checking root availability.
    pub fn parse_syntax(raw: &str) -> RingResult<Self> {
        let trimmed = raw.trim();
        if trimmed.is_empty() {
            return Err(RingError::invalid_input("virtual path must not be empty"));
        }
        if trimmed.contains('\0') {
            return Err(RingError::invalid_input("virtual path contains NUL byte"));
        }
        if trimmed.chars().any(|c| c.is_control()) {
            return Err(RingError::invalid_input(
                "virtual path contains control characters",
            ));
        }
        if trimmed.contains('\\') {
            return Err(RingError::invalid_input(
                "virtual path must use forward slashes, not backslashes",
            ));
        }

        let Some((root, rel)) = trimmed.split_once(":/") else {
            return Err(RingError::invalid_input(format!(
                "virtual path '{trimmed}' must have '<root>:/<path>' form"
            )));
        };

        if !is_valid_root_name(root) {
            return Err(RingError::invalid_input(format!(
                "invalid root name '{root}' in virtual path"
            )));
        }

        if rel.starts_with('/') {
            return Err(RingError::invalid_input(format!(
                "virtual path '{trimmed}' must not start with '//' after root"
            )));
        }

        let clean_rel = rel.trim_end_matches('/');
        if !clean_rel.is_empty() {
            for seg in clean_rel.split('/') {
                if seg.is_empty() || seg == "." || seg == ".." {
                    return Err(RingError::invalid_input(format!(
                        "invalid segment '{seg}' in virtual path '{trimmed}'"
                    )));
                }
                if seg.contains(':') {
                    return Err(RingError::invalid_input(format!(
                        "colon or drive letter rejected in virtual path '{trimmed}'"
                    )));
                }
                if seg.ends_with('.') || seg.ends_with(' ') {
                    return Err(RingError::invalid_input(format!(
                        "segment '{seg}' in virtual path '{trimmed}' must not end with '.' or space"
                    )));
                }
                let stem = seg.split('.').next().unwrap_or(seg);
                if RESERVED_WINDOWS_NAMES
                    .iter()
                    .any(|r| r.eq_ignore_ascii_case(stem))
                {
                    return Err(RingError::invalid_input(format!(
                        "reserved device name '{seg}' is not allowed in virtual path '{trimmed}'"
                    )));
                }
            }
        }

        Ok(Self(format!("{root}:/{clean_rel}")))
    }

    pub fn from_parts(root: &str, rel: &str) -> RingResult<Self> {
        let clean_rel = rel.trim_start_matches('/').trim_end_matches('/');
        Self::parse_syntax(&format!("{root}:/{clean_rel}"))
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }

    pub fn root(&self) -> &str {
        self.0.split_once(":/").map(|(r, _)| r).unwrap_or_default()
    }

    pub fn rel(&self) -> &str {
        self.0.split_once(":/").map(|(_, p)| p).unwrap_or_default()
    }

    pub fn file_name(&self) -> Option<&str> {
        let rel = self.rel();
        if rel.is_empty() {
            None
        } else {
            rel.rsplit('/').next()
        }
    }

    pub fn parent(&self) -> Option<VPath> {
        let rel = self.rel();
        if rel.is_empty() {
            return None;
        }
        match rel.rsplit_once('/') {
            Some((parent_rel, _)) => VPath::from_parts(self.root(), parent_rel).ok(),
            None => VPath::from_parts(self.root(), "").ok(),
        }
    }

    pub fn join(&self, child: &str) -> RingResult<VPath> {
        let child = child.trim_start_matches('/');
        if self.rel().is_empty() {
            Self::parse_syntax(&format!("{}:/{child}", self.root()))
        } else if child.is_empty() {
            Ok(self.clone())
        } else {
            Self::parse_syntax(&format!("{}/{child}", self.0))
        }
    }
}

impl fmt::Display for VPath {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

impl Serialize for VPath {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_str(&self.0)
    }
}

impl<'de> Deserialize<'de> for VPath {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let s = String::deserialize(deserializer)?;
        VPath::parse_syntax(&s).map_err(serde::de::Error::custom)
    }
}

pub fn is_valid_root_name(name: &str) -> bool {
    let bytes = name.as_bytes();
    if bytes.is_empty() || bytes.len() > 24 {
        return false;
    }
    bytes[0].is_ascii_lowercase()
        && bytes[1..]
            .iter()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || *b == b'_')
}

/// Sanitise a file or folder name before prompt inclusion (C2): strip control chars, clip to 120 chars.
pub fn sanitize_display_name(raw: &str) -> String {
    raw.chars().filter(|c| !c.is_control()).take(120).collect()
}

/// Reference to a file: handle (`f12`), VPath (`downloads:/a.pdf`), or `FileRecord` object (`{ "h": "f12", ... }`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum FileRef {
    Handle(String),
    VPath(VPath),
}

impl FileRef {
    pub fn is_handle_str(s: &str) -> bool {
        let bytes = s.as_bytes();
        bytes.len() > 1 && bytes[0] == b'f' && bytes[1..].iter().all(|b| b.is_ascii_digit())
    }
}

impl Serialize for FileRef {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        match self {
            FileRef::Handle(h) => serializer.serialize_str(h),
            FileRef::VPath(v) => serializer.serialize_str(v.as_str()),
        }
    }
}

impl<'de> Deserialize<'de> for FileRef {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let val = serde_json::Value::deserialize(deserializer)?;
        match val {
            serde_json::Value::String(s) => {
                if Self::is_handle_str(&s) {
                    Ok(FileRef::Handle(s))
                } else {
                    VPath::parse_syntax(&s)
                        .map(FileRef::VPath)
                        .map_err(serde::de::Error::custom)
                }
            }
            serde_json::Value::Object(map) => {
                let Some(h) = map.get("h").and_then(|v| v.as_str()) else {
                    return Err(serde::de::Error::custom(
                        "FileRecord object missing string field 'h'",
                    ));
                };
                if !Self::is_handle_str(h) {
                    return Err(serde::de::Error::custom(format!(
                        "invalid file handle '{h}'"
                    )));
                }
                Ok(FileRef::Handle(h.to_owned()))
            }
            _ => Err(serde::de::Error::custom(
                "expected file handle string, VPath string, or FileRecord object",
            )),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FileRecord {
    pub h: String,
    pub path: VPath,
    pub name: String,
    pub ext: String,
    pub size: u64,
    pub modified: String,
    pub is_dir: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RootInfo {
    pub name: String,
    pub available: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FileMeta {
    pub path: VPath,
    pub name: String,
    pub ext: String,
    pub size: u64,
    pub modified: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub modified_ns: Option<i128>,
    pub is_dir: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SearchSort {
    #[default]
    Name,
    ModifiedDesc,
    SizeDesc,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum FileTypeFilter {
    Pdf,
    Docx,
    Xlsx,
    Pptx,
    Csv,
    Txt,
    Image,
    Other,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SearchQuery {
    pub root: VPath,
    #[serde(default)]
    pub name_glob: Option<String>,
    #[serde(default)]
    pub name_contains: Option<String>,
    #[serde(default)]
    pub content_query: Option<String>,
    #[serde(default)]
    pub types: Vec<FileTypeFilter>,
    #[serde(default)]
    pub modified_after: Option<String>,
    #[serde(default)]
    pub modified_before: Option<String>,
    #[serde(default)]
    pub min_size_kb: Option<u64>,
    #[serde(default)]
    pub max_size_kb: Option<u64>,
    #[serde(default = "default_true")]
    pub recursive: bool,
    #[serde(default)]
    pub sort: SearchSort,
    #[serde(default = "default_search_limit")]
    pub limit: usize,
}

fn default_true() -> bool {
    true
}

fn default_search_limit() -> usize {
    100
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SearchOutcome {
    pub files: Vec<FileMeta>,
    pub truncated: bool,
    pub scanned: usize,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Effect {
    Read,
    Artifact,
    LocalWrite,
    Send,
    Meta,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Tier {
    None,
    Safe,
    Confirm,
    Strict,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TaintLevel {
    Names,
    Content,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TaintSource {
    File,
    Email,
    Kb,
    Agent,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Taint {
    pub level: TaintLevel,
    pub source: TaintSource,
    #[serde(rename = "ref")]
    pub source_ref: String,
    pub step_id: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RunStatus {
    Running,
    WaitingApproval,
    Completed,
    Partial,
    Failed,
    Cancelled,
    Interrupted,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum StepStatus {
    Pending,
    Running,
    WaitingApproval,
    Done,
    Failed,
    Skipped,
    SkippedDryRun,
    Denied,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum OpKind {
    Mkdir,
    Move,
    Copy,
    Rename,
    Trash,
    Archive,
    Restore,
}

impl OpKind {
    pub fn as_str(&self) -> &'static str {
        match self {
            OpKind::Mkdir => "mkdir",
            OpKind::Move => "move",
            OpKind::Copy => "copy",
            OpKind::Rename => "rename",
            OpKind::Trash => "trash",
            OpKind::Archive => "archive",
            OpKind::Restore => "restore",
        }
    }

    pub fn from_db(s: &str) -> RingResult<Self> {
        match s {
            "mkdir" => Ok(OpKind::Mkdir),
            "move" => Ok(OpKind::Move),
            "copy" => Ok(OpKind::Copy),
            "rename" => Ok(OpKind::Rename),
            "trash" => Ok(OpKind::Trash),
            "archive" => Ok(OpKind::Archive),
            "restore" => Ok(OpKind::Restore),
            other => Err(RingError::internal(format!("unknown op kind '{other}'"))),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum JournalKind {
    FileOps,
    Email,
    Memory,
}

impl JournalKind {
    pub fn as_str(&self) -> &'static str {
        match self {
            JournalKind::FileOps => "file_ops",
            JournalKind::Email => "email",
            JournalKind::Memory => "memory",
        }
    }

    pub fn from_db(s: &str) -> RingResult<Self> {
        match s {
            "file_ops" => Ok(JournalKind::FileOps),
            "email" => Ok(JournalKind::Email),
            "memory" => Ok(JournalKind::Memory),
            other => Err(RingError::internal(format!(
                "unknown journal kind '{other}'"
            ))),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum JournalStatus {
    Pending,
    Applied,
    Partial,
    Undone,
    UndoPartial,
    Expired,
}

impl JournalStatus {
    pub fn as_str(&self) -> &'static str {
        match self {
            JournalStatus::Pending => "pending",
            JournalStatus::Applied => "applied",
            JournalStatus::Partial => "partial",
            JournalStatus::Undone => "undone",
            JournalStatus::UndoPartial => "undo_partial",
            JournalStatus::Expired => "expired",
        }
    }

    pub fn from_db(s: &str) -> RingResult<Self> {
        match s {
            "pending" => Ok(JournalStatus::Pending),
            "applied" => Ok(JournalStatus::Applied),
            "partial" => Ok(JournalStatus::Partial),
            "undone" => Ok(JournalStatus::Undone),
            "undo_partial" => Ok(JournalStatus::UndoPartial),
            "expired" => Ok(JournalStatus::Expired),
            other => Err(RingError::internal(format!(
                "unknown journal status '{other}'"
            ))),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum OpStatus {
    Pending,
    Done,
    Failed,
    Skipped,
    Undone,
    UndoFailed,
}

impl OpStatus {
    pub fn as_str(&self) -> &'static str {
        match self {
            OpStatus::Pending => "pending",
            OpStatus::Done => "done",
            OpStatus::Failed => "failed",
            OpStatus::Skipped => "skipped",
            OpStatus::Undone => "undone",
            OpStatus::UndoFailed => "undo_failed",
        }
    }

    pub fn from_db(s: &str) -> RingResult<Self> {
        match s {
            "pending" => Ok(OpStatus::Pending),
            "done" => Ok(OpStatus::Done),
            "failed" => Ok(OpStatus::Failed),
            "skipped" => Ok(OpStatus::Skipped),
            "undone" => Ok(OpStatus::Undone),
            "undo_failed" => Ok(OpStatus::UndoFailed),
            other => Err(RingError::internal(format!("unknown op status '{other}'"))),
        }
    }
}

/// Operation sent to `FileHost::apply`. Contains VPaths only, never absolute paths.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "op", rename_all = "snake_case")]
pub enum FileOp {
    Mkdir {
        idx: usize,
        to: VPath,
    },
    Move {
        idx: usize,
        from: VPath,
        to: VPath,
        #[serde(default)]
        sha256: Option<String>,
    },
    Copy {
        idx: usize,
        from: VPath,
        to: VPath,
        #[serde(default)]
        sha256: Option<String>,
    },
    Rename {
        idx: usize,
        from: VPath,
        to: VPath,
        #[serde(default)]
        sha256: Option<String>,
    },
    Trash {
        idx: usize,
        journal_id: String,
        from: VPath,
        #[serde(default)]
        sha256: Option<String>,
    },
    Archive {
        idx: usize,
        to: VPath,
        sources: Vec<VPath>,
    },
}

impl FileOp {
    pub fn idx(&self) -> usize {
        match self {
            FileOp::Mkdir { idx, .. }
            | FileOp::Move { idx, .. }
            | FileOp::Copy { idx, .. }
            | FileOp::Rename { idx, .. }
            | FileOp::Trash { idx, .. }
            | FileOp::Archive { idx, .. } => *idx,
        }
    }

    pub fn kind(&self) -> OpKind {
        match self {
            FileOp::Mkdir { .. } => OpKind::Mkdir,
            FileOp::Move { .. } => OpKind::Move,
            FileOp::Copy { .. } => OpKind::Copy,
            FileOp::Rename { .. } => OpKind::Rename,
            FileOp::Trash { .. } => OpKind::Trash,
            FileOp::Archive { .. } => OpKind::Archive,
        }
    }

    pub fn from_vpath(&self) -> Option<&VPath> {
        match self {
            FileOp::Mkdir { .. } | FileOp::Archive { .. } => None,
            FileOp::Move { from, .. }
            | FileOp::Copy { from, .. }
            | FileOp::Rename { from, .. }
            | FileOp::Trash { from, .. } => Some(from),
        }
    }

    pub fn to_vpath(&self) -> Option<&VPath> {
        match self {
            FileOp::Mkdir { to, .. }
            | FileOp::Move { to, .. }
            | FileOp::Copy { to, .. }
            | FileOp::Rename { to, .. }
            | FileOp::Archive { to, .. } => Some(to),
            FileOp::Trash { .. } => None,
        }
    }
}

/// Journaled operation passed to `FileHost::undo`. Contains VPaths only.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AppliedOp {
    pub journal_id: String,
    pub idx: usize,
    pub op: OpKind,
    pub from: Option<VPath>,
    pub to: Option<VPath>,
    pub size_bytes: Option<u64>,
    pub sha256: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "outcome", rename_all = "snake_case")]
pub enum OpOutcome {
    Applied {
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        dirs_created: Vec<VPath>,
    },
    Conflict {
        reason: String,
    },
    UndoConflict {
        reason: String,
    },
    Failed {
        code: String,
        reason: String,
    },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PreviewConflict {
    Renamed,
    Skipped,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FileOpPreviewItem {
    pub idx: usize,
    pub op: OpKind,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub from: Option<VPath>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub to: Option<VPath>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub size: Option<u64>,
    pub conflict: Option<PreviewConflict>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct FileOpsCounts {
    #[serde(default, skip_serializing_if = "is_zero")]
    pub r#move: usize,
    #[serde(default, skip_serializing_if = "is_zero")]
    pub copy: usize,
    #[serde(default, skip_serializing_if = "is_zero")]
    pub rename: usize,
    #[serde(default, skip_serializing_if = "is_zero")]
    pub trash: usize,
    #[serde(default, skip_serializing_if = "is_zero")]
    pub archive: usize,
    pub mkdir: usize,
    pub conflicts: usize,
    pub skipped: usize,
}

fn is_zero(v: &usize) -> bool {
    *v == 0
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FileOpsPreview {
    pub kind: String,
    pub journal_id: String,
    pub counts: FileOpsCounts,
    pub ops: Vec<FileOpPreviewItem>,
    pub truncated: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct UndoPreview {
    pub kind: String,
    pub journal_id: String,
    pub label: String,
    pub op_count: usize,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct PlanPins {
    #[serde(default)]
    pub source_root: Vec<String>,
    #[serde(default)]
    pub dest_root: Vec<String>,
    #[serde(default)]
    pub recipients: Vec<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ConflictPolicy {
    #[default]
    Rename,
    Skip,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct JournalRow {
    pub journal_id: String,
    pub run_id: String,
    pub step_id: String,
    pub user_id: String,
    pub kind: JournalKind,
    pub label: String,
    pub status: JournalStatus,
    pub created_at: String,
    pub undone_at: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct JournalOpRow {
    pub journal_id: String,
    pub idx: usize,
    pub op: OpKind,
    pub src: Option<String>,
    pub dst: Option<String>,
    pub src_vpath: Option<VPath>,
    pub dst_vpath: Option<VPath>,
    pub size_bytes: Option<u64>,
    pub sha256: Option<String>,
    pub status: OpStatus,
    pub error: Option<String>,
}

pub fn now_utc_rfc3339() -> String {
    chrono::Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Secs, true)
}

pub fn new_id_map<V>() -> BTreeMap<String, V> {
    BTreeMap::new()
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RunMode {
    #[default]
    Run,
    DryRun,
}

impl RunMode {
    pub fn as_str(&self) -> &'static str {
        match self {
            RunMode::Run => "run",
            RunMode::DryRun => "dry_run",
        }
    }

    pub fn from_db(s: &str) -> RingResult<Self> {
        match s {
            "run" => Ok(RunMode::Run),
            "dry_run" => Ok(RunMode::DryRun),
            other => Err(RingError::internal(format!("unknown run mode '{other}'"))),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AutoApprove {
    #[default]
    None,
    Safe,
}

impl AutoApprove {
    pub fn as_str(&self) -> &'static str {
        match self {
            AutoApprove::None => "none",
            AutoApprove::Safe => "safe",
        }
    }

    pub fn from_db(s: &str) -> RingResult<Self> {
        match s {
            "none" => Ok(AutoApprove::None),
            "safe" => Ok(AutoApprove::Safe),
            other => Err(RingError::internal(format!(
                "unknown auto_approve '{other}'"
            ))),
        }
    }
}

impl RunStatus {
    pub fn as_str(&self) -> &'static str {
        match self {
            RunStatus::Running => "running",
            RunStatus::WaitingApproval => "waiting_approval",
            RunStatus::Completed => "completed",
            RunStatus::Partial => "partial",
            RunStatus::Failed => "failed",
            RunStatus::Cancelled => "cancelled",
            RunStatus::Interrupted => "interrupted",
        }
    }

    pub fn from_db(s: &str) -> RingResult<Self> {
        match s {
            "running" => Ok(RunStatus::Running),
            "waiting_approval" => Ok(RunStatus::WaitingApproval),
            "completed" => Ok(RunStatus::Completed),
            "partial" => Ok(RunStatus::Partial),
            "failed" => Ok(RunStatus::Failed),
            "cancelled" => Ok(RunStatus::Cancelled),
            "interrupted" => Ok(RunStatus::Interrupted),
            other => Err(RingError::internal(format!("unknown run status '{other}'"))),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PlanSource {
    Recipe,
    Planner,
    Chat,
}

impl PlanSource {
    pub fn as_str(&self) -> &'static str {
        match self {
            PlanSource::Recipe => "recipe",
            PlanSource::Planner => "planner",
            PlanSource::Chat => "chat",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PlanStep {
    pub id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub recipe: Option<String>,
    pub tool: String,
    pub title: String,
    pub agent: String,
    pub effect: Effect,
    pub tier: Tier,
    pub args: serde_json::Value,
    #[serde(default)]
    pub fill: Vec<String>,
    pub status: StepStatus,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PlanSlotInfo {
    #[serde(default)]
    pub value: serde_json::Value,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pin: Option<String>,
    #[serde(default = "default_slot_type_str")]
    pub slot_type: String,
    #[serde(default)]
    pub required: bool,
}

fn default_slot_type_str() -> String {
    "string".to_owned()
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Plan {
    pub plan_id: String,
    pub run_id: String,
    pub revision: u32,
    pub source: PlanSource,
    pub goal: String,
    pub pins: PlanPins,
    pub steps: Vec<PlanStep>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub slots: BTreeMap<String, BTreeMap<String, PlanSlotInfo>>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PlanInstanceMeta {
    pub prefix: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub recipe_id: Option<String>,
    #[serde(default)]
    pub intent: String,
    #[serde(default)]
    pub started: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub missing_slot_reason: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PlannedStepMeta {
    pub step_id: String,
    pub instance: String,
    pub recipe_step_id: String,
    #[serde(default = "default_on_error_str")]
    pub on_error: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub hint: Option<String>,
    #[serde(default)]
    pub context: Vec<String>,
    #[serde(default = "default_true_flag")]
    pub planned_before_taint: bool,
    #[serde(default)]
    pub is_loose: bool,
}

fn default_on_error_str() -> String {
    "abort".to_owned()
}

fn default_true_flag() -> bool {
    true
}

fn default_one_u64() -> u64 {
    1
}

/// User-submitted plan modification payload for `POST /api/ring/runs/{run_id}/plan` (C3).
/// Unknown fields (such as `reorder_steps`) are rejected with `400 Bad Request`.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct EditPlanRequest {
    #[serde(default)]
    pub remove_steps: Vec<String>,
    #[serde(default)]
    pub set_intent: BTreeMap<String, String>,
    #[serde(default)]
    pub set_slots: BTreeMap<String, BTreeMap<String, serde_json::Value>>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct RunState {
    #[serde(default)]
    pub handles: BTreeMap<String, FileRecord>,
    #[serde(default = "default_next_handle")]
    pub next_handle: usize,
    #[serde(default)]
    pub taint: Vec<Taint>,
    #[serde(default)]
    pub slots: BTreeMap<String, BTreeMap<String, serde_json::Value>>,
    #[serde(default)]
    pub instances: Vec<PlanInstanceMeta>,
    #[serde(default)]
    pub step_meta: BTreeMap<String, PlannedStepMeta>,
    #[serde(default = "default_one_u64")]
    pub plan_version: u64,
    #[serde(default)]
    pub extra_pins: PlanPins,
    #[serde(default)]
    pub step_outputs: BTreeMap<String, serde_json::Value>,
    #[serde(default)]
    pub facts: BTreeMap<String, String>,
    #[serde(default)]
    pub undo_journals: Vec<String>,
    #[serde(default)]
    pub remaining: Vec<String>,
    #[serde(default)]
    pub model_calls: usize,
    #[serde(default)]
    pub model_used: String,
    #[serde(default)]
    pub replans: u32,
    #[serde(default)]
    pub waiting_step_id: Option<String>,
    #[serde(default)]
    pub messages: BTreeMap<String, MailSummaryRecord>,
    #[serde(default = "default_next_handle")]
    pub next_msg_handle: usize,
    #[serde(default)]
    pub contacts: BTreeMap<String, ContactRecord>,
    #[serde(default = "default_next_handle")]
    pub next_contact_handle: usize,
    #[serde(default)]
    pub run_artifacts: Vec<String>,
    #[serde(default)]
    pub user_attachments: Vec<String>,
    #[serde(default)]
    pub delegations_count: usize,
    #[serde(default)]
    pub tables: BTreeMap<String, StoredTable>,
    #[serde(default = "default_next_handle")]
    pub next_table: usize,
    #[serde(default)]
    pub prompt_tokens: u64,
    #[serde(default)]
    pub completion_tokens: u64,
}

impl Default for RunState {
    fn default() -> Self {
        Self {
            handles: BTreeMap::new(),
            next_handle: default_next_handle(),
            taint: Vec::new(),
            slots: BTreeMap::new(),
            instances: Vec::new(),
            step_meta: BTreeMap::new(),
            plan_version: default_one_u64(),
            extra_pins: PlanPins::default(),
            step_outputs: BTreeMap::new(),
            facts: BTreeMap::new(),
            undo_journals: Vec::new(),
            remaining: Vec::new(),
            model_calls: 0,
            model_used: String::new(),
            replans: 0,
            waiting_step_id: None,
            messages: BTreeMap::new(),
            next_msg_handle: default_next_handle(),
            contacts: BTreeMap::new(),
            next_contact_handle: default_next_handle(),
            run_artifacts: Vec::new(),
            user_attachments: Vec::new(),
            delegations_count: 0,
            tables: BTreeMap::new(),
            next_table: default_next_handle(),
            prompt_tokens: 0,
            completion_tokens: 0,
        }
    }
}

fn default_next_handle() -> usize {
    1
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct RingEvent {
    pub seq: i64,
    pub ts: String,
    pub run_id: String,
    pub event: String,
    pub data: serde_json::Value,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DoneStatus {
    Completed,
    Partial,
    Failed,
    Cancelled,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RunRow {
    pub run_id: String,
    pub user_id: String,
    pub client: String,
    pub prompt: String,
    pub mode: RunMode,
    pub auto_approve: AutoApprove,
    pub status: RunStatus,
    pub route_kind: Option<String>,
    pub recipe_id: Option<String>,
    pub parent_run_id: Option<String>,
    pub depth: u32,
    pub plan_json: Option<String>,
    pub state_json: Option<String>,
    pub summary: Option<String>,
    pub created_at: String,
    pub updated_at: String,
    pub finished_at: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub thread_id: Option<String>,
    #[serde(default)]
    pub turn_index: i64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub thinking_summary: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RingThreadSummary {
    pub thread_id: String,
    pub user_id: String,
    pub title: String,
    pub compacted_summary: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub active_run_id: Option<String>,
    pub waiting_approval: bool,
    pub run_count: usize,
    pub created_at: String,
    pub updated_at: String,
    #[serde(default)]
    pub pinned: bool,
    #[serde(default)]
    pub archived: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RingThreadDetail {
    pub thread: RingThreadSummary,
    pub runs: Vec<RunRow>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TelemetryEntry {
    pub id: i64,
    pub scope_id: String,
    pub user_id: String,
    pub source: String,
    pub event_time: String,
    pub metric_key: String,
    pub metric_val: String,
    pub tags: String,
    pub summary: String,
    pub raw_json: String,
    pub created_at: String,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct InsertTelemetryInput {
    pub scope_id: String,
    pub source: String,
    #[serde(default)]
    pub event_time: Option<String>,
    pub metric_key: String,
    pub metric_val: String,
    #[serde(default)]
    pub tags: String,
    pub summary: String,
    #[serde(default)]
    pub raw_json: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ProfileEntry {
    pub id: i64,
    pub category: String,
    pub key: String,
    pub value: String,
    pub source_run_id: String,
    pub confidence: f64,
    pub tainted: bool,
    pub updated_at: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ThreadDocRow {
    pub doc_handle: String,
    pub thread_id: String,
    pub user_id: String,
    pub vpath: String,
    pub name: String,
    pub kind: String,
    pub role: String,
    pub sha256: String,
    pub extracted_text: String,
    pub char_count: i64,
    pub truncated: bool,
    pub tainted: bool,
    pub created_at: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UpsertThreadDocInput<'a> {
    pub thread_id: &'a str,
    pub user_id: &'a str,
    pub vpath: &'a str,
    pub name: &'a str,
    pub kind: &'a str,
    pub role: &'a str,
    pub sha256: &'a str,
    pub extracted_text: &'a str,
    pub tainted: bool,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct EmailEdits {
    #[serde(default)]
    pub subject: Option<String>,
    #[serde(default)]
    pub body: Option<String>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct DecisionExtras {
    #[serde(default)]
    pub edits: Option<EmailEdits>,
    #[serde(default)]
    pub exclude_ops: Vec<usize>,
}

fn default_memory_inclusion() -> String {
    "relevant".to_owned()
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MemoryItem {
    pub id: i64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub bot_id: Option<String>,
    pub kind: String,
    pub key: String,
    pub value: String,
    #[serde(default = "default_memory_inclusion")]
    pub inclusion: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub expires_at: Option<String>,
    pub source_run_id: Option<String>,
    pub updated_at: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ContactRow {
    pub id: i64,
    pub name: String,
    pub email: String,
    pub role: String,
    pub aliases: String,
    pub source: String,
    pub use_count: i64,
    pub created_at: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ContactRecord {
    pub h: String,
    pub name: String,
    pub email: String,
    pub role: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MailSummaryRecord {
    pub h: String,
    #[serde(skip_serializing, default)]
    pub backend_id: String,
    pub from: String,
    pub to: Vec<String>,
    pub subject: String,
    pub date: String,
    pub snippet: String,
    pub has_attachments: bool,
    pub thread_key: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DraftStatus {
    Draft,
    Blocked,
    Queued,
    Sending,
    Sent,
    Cancelled,
    Failed,
}

impl DraftStatus {
    pub fn as_str(&self) -> &'static str {
        match self {
            DraftStatus::Draft => "draft",
            DraftStatus::Blocked => "blocked",
            DraftStatus::Queued => "queued",
            DraftStatus::Sending => "sending",
            DraftStatus::Sent => "sent",
            DraftStatus::Cancelled => "cancelled",
            DraftStatus::Failed => "failed",
        }
    }

    pub fn from_db(s: &str) -> RingResult<Self> {
        match s {
            "draft" => Ok(DraftStatus::Draft),
            "blocked" => Ok(DraftStatus::Blocked),
            "queued" => Ok(DraftStatus::Queued),
            "sending" => Ok(DraftStatus::Sending),
            "sent" => Ok(DraftStatus::Sent),
            "cancelled" => Ok(DraftStatus::Cancelled),
            "failed" => Ok(DraftStatus::Failed),
            other => Err(RingError::internal(format!(
                "unknown draft status '{other}'"
            ))),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct EmailAttachmentMeta {
    pub name: String,
    pub abs_path: String,
    pub size: u64,
    pub sha256: String,
    pub source: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DraftRow {
    pub draft_id: String,
    pub run_id: String,
    pub user_id: String,
    pub to: Vec<String>,
    pub cc: Vec<String>,
    pub subject: String,
    pub body: String,
    pub attachments: Vec<EmailAttachmentMeta>,
    pub in_reply_to: Option<String>,
    pub status: DraftStatus,
    pub created_at: String,
    pub send_after: Option<String>,
    pub sent_at: Option<String>,
    pub message_id: Option<String>,
}

fn default_avatar_color() -> String {
    "slate".to_owned()
}

fn default_avatar_glyph() -> String {
    "monogram".to_owned()
}

fn default_memory_cap_chars() -> usize {
    2400
}

/// Ring delegation persona loaded from `bots/*.toml` (`ring_tools` separate from legacy `tools`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RingBotPersona {
    pub id: String,
    pub name: String,
    pub description: String,
    pub system_prompt: String,
    #[serde(default)]
    pub ring_tools: Vec<String>,
    #[serde(default)]
    pub role_template: String,
    #[serde(default)]
    pub persona: String,
    #[serde(default = "default_avatar_color")]
    pub avatar_color: String,
    #[serde(default = "default_avatar_glyph")]
    pub avatar_glyph: String,
    #[serde(default)]
    pub greeting: String,
    #[serde(default = "default_memory_cap_chars")]
    pub memory_cap_chars: usize,
}

impl Default for RingBotPersona {
    fn default() -> Self {
        Self {
            id: String::new(),
            name: String::new(),
            description: String::new(),
            system_prompt: String::new(),
            ring_tools: Vec::new(),
            role_template: String::new(),
            persona: String::new(),
            avatar_color: default_avatar_color(),
            avatar_glyph: default_avatar_glyph(),
            greeting: String::new(),
            memory_cap_chars: default_memory_cap_chars(),
        }
    }
}

/// One grounded finding inside [`AgentReport`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AgentFinding {
    pub claim: String,
    pub source: String,
}

/// Error payload inside [`AgentReport`] when a child delegation stops early (e.g. `delegation_budget`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AgentReportError {
    pub code: String,
    pub message: String,
}

impl From<&RingError> for AgentReportError {
    fn from(err: &RingError) -> Self {
        Self {
            code: err.code.to_owned(),
            message: err.message.clone(),
        }
    }
}

/// Structured report returned by `ask_agent` (CONTRACTS C6.3 #19, C8.6).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AgentReport {
    pub ok: bool,
    pub summary: String,
    #[serde(default)]
    pub findings: Vec<AgentFinding>,
    #[serde(default)]
    pub tables: Vec<String>,
    #[serde(default)]
    pub artifacts: Vec<String>,
    #[serde(default)]
    pub remaining: Vec<String>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub facts: BTreeMap<String, String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<AgentReportError>,
}

/// Cell value extracted from structured documents or verified by code.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", content = "value", rename_all = "snake_case")]
pub enum TableCellValue {
    Text(String),
    Number(f64),
    Date(String),
    Empty,
}

impl TableCellValue {
    /// Human/spreadsheet representation without verification suffix.
    pub fn as_text(&self) -> String {
        match self {
            Self::Text(s) | Self::Date(s) => s.clone(),
            Self::Number(n) => format_compact_number(*n),
            Self::Empty => String::new(),
        }
    }

    pub fn to_json_value(&self) -> serde_json::Value {
        match self {
            Self::Text(s) | Self::Date(s) => serde_json::Value::String(s.clone()),
            Self::Number(n) => serde_json::json!(*n),
            Self::Empty => serde_json::Value::String(String::new()),
        }
    }
}

/// Format finite numbers cleanly for facts, spreadsheets, and previews.
pub fn format_compact_number(n: f64) -> String {
    if !n.is_finite() {
        return "0".to_owned();
    }
    let rounded = if n.abs() < 1e-12 { 0.0 } else { n };
    if (rounded.fract()).abs() < 1e-9 {
        format!("{}", rounded as i64)
    } else {
        let s = format!("{rounded:.6}");
        let trimmed = s.trim_end_matches('0').trim_end_matches('.');
        trimmed.to_owned()
    }
}

/// Table extracted directly from a CSV/XLSX/DOCX/PDF document.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct DocTable {
    pub name: String,
    pub header: Vec<String>,
    pub rows: Vec<Vec<TableCellValue>>,
    #[serde(default)]
    pub page: Option<u32>,
}

/// Single cell stored inside a `RunState` table with verification metadata.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct StoredCell {
    pub value: TableCellValue,
    pub verified: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub quote: Option<String>,
    #[serde(default)]
    pub raw: String,
}

impl StoredCell {
    /// Text representation for previews and spreadsheets; appends `" (review)"` if unverified.
    pub fn display_text(&self) -> String {
        let base = if !self.raw.trim().is_empty() && !self.verified {
            self.raw.trim().to_owned()
        } else {
            self.value.as_text()
        };
        if self.verified || base.ends_with(" (review)") {
            base
        } else if base.is_empty() {
            " (review)".to_owned()
        } else {
            format!("{base} (review)")
        }
    }

    pub fn to_xlsx_value(&self) -> serde_json::Value {
        if self.verified {
            self.value.to_json_value()
        } else {
            serde_json::Value::String(self.display_text())
        }
    }
}

/// Verified or layout-extracted table persisted inside [`RunState`].
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct StoredTable {
    pub id: String,
    pub name: String,
    pub headers: Vec<String>,
    pub rows: Vec<Vec<StoredCell>>,
    #[serde(default)]
    pub requires_review: bool,
    pub source: String,
}

/// Hard character budget for `"About me"` (`ring_profile`) per CONTRACTS §5.4 / PLAN P3.1.
pub const ABOUT_ME_CAP_CHARS: usize = 1400;
/// Default coworker memory budget (`memory_cap_chars`) per CONTRACTS §7.1.
pub const DEFAULT_MEMORY_CAP_CHARS: usize = 2400;
/// Maximum character count per thread checkpoint heading (PLAN P3.3).
pub const CHECKPOINT_HEADING_CAP_CHARS: usize = 400;
/// Maximum total formatted length of a thread checkpoint (PLAN P3.3).
pub const CHECKPOINT_TOTAL_CAP_CHARS: usize = 1600;
/// Maximum operations applied during one background memory capture review (CONTRACTS §7.2 / A9).
pub const CAPTURE_MAX_OPS: usize = 20;
/// Idle threshold (seconds) before background memory capture runs with >= 3 new turns (CONTRACTS §7.2 / A9).
pub const CAPTURE_IDLE_SECS: i64 = 15 * 60;
/// Minimum uncaptured turns needed to trigger idle memory capture (CONTRACTS §7.2 / A9).
pub const CAPTURE_IDLE_MIN_TURNS: usize = 3;
/// Turn cadence interval for automatic memory capture (CONTRACTS §7.2 / A9).
pub const CAPTURE_TURN_INTERVAL: usize = 20;
/// Default expiration window (hours) for unattended routine approval cards (CONTRACTS §2.1 / A8).
pub const ROUTINE_CARD_TTL_HOURS: i64 = 24;

/// Row in `ring_memory_journal` recording every memory/profile change for deterministic Undo (CONTRACTS §2.1).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MemoryJournalEntry {
    pub id: i64,
    pub journal_id: String,
    pub user_id: String,
    pub bot_id: Option<String>,
    pub op: String,
    pub target_kind: String,
    pub item_key: String,
    pub before_json: Option<String>,
    pub after_json: Option<String>,
    pub source_run_id: Option<String>,
    pub tainted: bool,
    pub undone: bool,
    pub created_at: String,
    pub undone_at: Option<String>,
}

/// Character accounting stats returned by `GET /api/memory` (CONTRACTS §5.4).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MemoryStats {
    pub about_me_chars: usize,
    pub about_me_cap: usize,
    pub coworker_chars: usize,
    pub coworker_cap: usize,
}

/// Coworker memory rows grouped by A6 `inclusion` (`always` vs `relevant`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CoworkerMemoryGroups {
    pub always: Vec<MemoryItem>,
    pub relevant: Vec<MemoryItem>,
}

/// Response body for `GET /api/memory` matching CONTRACTS §5.4 / A6.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct GroupedMemoryResponse {
    pub about_me: Vec<ProfileEntry>,
    pub coworker_memory: CoworkerMemoryGroups,
    pub stats: MemoryStats,
}

/// Input parameters for transactional v2 memory/profile creation.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CreateMemoryV2Input<'a> {
    pub target: &'a str,
    pub bot_id: Option<&'a str>,
    pub kind: &'a str,
    pub key: &'a str,
    pub value: &'a str,
    pub inclusion: Option<&'a str>,
    pub expires_at: Option<&'a str>,
    pub cap_chars: usize,
    pub source_run_id: Option<&'a str>,
    pub tainted: bool,
}

/// Result of a v2 memory write or patch containing the persisted item JSON and journal ID.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct MemoryV2WriteResult {
    pub item: serde_json::Value,
    pub journal_id: String,
}

/// Summary returned by deterministic nightly memory tidying (`RingStore::tidy_memory`).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct MemoryTidyReport {
    pub expired_deleted: usize,
    pub duplicates_removed: usize,
    pub journal_ids: Vec<String>,
}

/// Persistent interactive or routine card row in `ring_cards` (CONTRACTS §2.1 / A8).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RingCardRow {
    pub card_id: String,
    pub thread_id: Option<String>,
    pub run_id: Option<String>,
    pub user_id: String,
    pub kind: String,
    pub status: String,
    pub approval_id: Option<String>,
    pub expires_at: Option<String>,
    pub payload_json: String,
    pub resolution_json: Option<String>,
    pub created_at: String,
    pub resolved_at: Option<String>,
}

/// Trigger inputs evaluated for A9 background memory capture cadence.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CaptureTriggerContext {
    pub total_completed_turns: usize,
    pub last_capture_turn: usize,
    pub idle_secs: i64,
    pub closing: bool,
    pub tainted: bool,
}

/// Candidate memory operation emitted by constrained capture inference.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CaptureCandidate {
    pub kind: String,
    pub key: String,
    pub line: String,
    pub quote: String,
    #[serde(default)]
    pub inclusion: Option<String>,
}

/// Structured 6-heading thread checkpoint (PLAN P3.3).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ThreadCheckpoint {
    pub goal: String,
    pub decisions: String,
    pub open_asks: String,
    pub done: String,
    pub identifiers: String,
    pub unverified: String,
}

impl ThreadCheckpoint {
    /// Enforce per-heading (`<= 400`) and total (`<= 1600`) character budgets and render Markdown.
    pub fn to_markdown(&self) -> String {
        fn cap(s: &str, max_chars: usize) -> String {
            let trimmed = s.trim();
            if trimmed.chars().count() <= max_chars {
                return trimmed.to_owned();
            }
            if max_chars <= 3 {
                return trimmed.chars().take(max_chars).collect();
            }
            let head: String = trimmed.chars().take(max_chars - 3).collect();
            format!("{head}...")
        }

        let mut secs = [
            cap(&self.goal, CHECKPOINT_HEADING_CAP_CHARS),
            cap(&self.decisions, CHECKPOINT_HEADING_CAP_CHARS),
            cap(&self.open_asks, CHECKPOINT_HEADING_CAP_CHARS),
            cap(&self.done, CHECKPOINT_HEADING_CAP_CHARS),
            cap(&self.identifiers, CHECKPOINT_HEADING_CAP_CHARS),
            cap(&self.unverified, CHECKPOINT_HEADING_CAP_CHARS),
        ];

        let render = |s: &[String; 6]| -> String {
            format!(
                "## Goal\n{}\n\n## Decisions\n{}\n\n## Open asks\n{}\n\n## Done\n{}\n\n## Identifiers\n{}\n\n## Unverified\n{}",
                s[0], s[1], s[2], s[3], s[4], s[5]
            )
        };

        let mut md = render(&secs);
        while md.chars().count() > CHECKPOINT_TOTAL_CAP_CHARS {
            let Some((longest_idx, longest_len)) = secs
                .iter()
                .enumerate()
                .map(|(i, v)| (i, v.chars().count()))
                .max_by_key(|&(_, len)| len)
            else {
                break;
            };
            if longest_len <= 12 {
                return md.chars().take(CHECKPOINT_TOTAL_CAP_CHARS).collect();
            }
            let excess = md.chars().count() - CHECKPOINT_TOTAL_CAP_CHARS;
            let trim_by = (excess / 2).max(16).min(longest_len.saturating_sub(8));
            let target = longest_len.saturating_sub(trim_by);
            secs[longest_idx] = cap(&secs[longest_idx], target);
            md = render(&secs);
        }
        md
    }
}

pub const MAX_ROUTINE_CATCH_UP: usize = 24;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum RoutineMissedPolicy {
    #[default]
    Skip,
    RunOnce,
    CatchUp,
}

impl RoutineMissedPolicy {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Skip => "skip",
            Self::RunOnce => "run_once",
            Self::CatchUp => "catch_up",
        }
    }

    pub fn parse(s: &str) -> RingResult<Self> {
        match s.trim().to_ascii_lowercase().as_str() {
            "" | "skip" => Ok(Self::Skip),
            "run_once" => Ok(Self::RunOnce),
            "catch_up" => Ok(Self::CatchUp),
            other => Err(RingError::invalid_input(format!(
                "invalid missed_policy '{other}' (expected skip|run_once|catch_up)"
            ))),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum RoutineOverlapPolicy {
    #[default]
    Skip,
    #[serde(alias = "queue")]
    Wait,
    Replace,
}

impl RoutineOverlapPolicy {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Skip => "skip",
            Self::Wait => "wait",
            Self::Replace => "replace",
        }
    }

    pub fn parse(s: &str) -> RingResult<Self> {
        match s.trim().to_ascii_lowercase().as_str() {
            "" | "skip" => Ok(Self::Skip),
            "wait" | "queue" => Ok(Self::Wait),
            "replace" => Ok(Self::Replace),
            other => Err(RingError::invalid_input(format!(
                "invalid overlap_policy '{other}' (expected skip|wait|queue|replace)"
            ))),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum RoutineRunLocation {
    #[default]
    Thread,
    Main,
}

impl RoutineRunLocation {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Thread => "thread",
            Self::Main => "main",
        }
    }

    pub fn parse(s: &str) -> RingResult<Self> {
        match s.trim().to_ascii_lowercase().as_str() {
            "" | "thread" => Ok(Self::Thread),
            "main" => Ok(Self::Main),
            other => Err(RingError::invalid_input(format!(
                "invalid run_location '{other}' (expected thread|main)"
            ))),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RoutineRow {
    pub id: String,
    pub user_id: String,
    pub bot_id: String,
    pub title_sentence: String,
    pub trigger_kind: String,
    pub schedule: String,
    pub recipe_id: String,
    pub slots_json: String,
    pub mode: String,
    pub watch_query_json: String,
    pub last_hash: Option<String>,
    pub quiet_hours: String,
    pub missed_policy: RoutineMissedPolicy,
    pub overlap_policy: RoutineOverlapPolicy,
    pub run_location: RoutineRunLocation,
    pub until_at: Option<String>,
    pub enabled: bool,
    pub fail_count: i64,
    pub running_since: Option<String>,
    pub last_run_at: Option<String>,
    pub last_status: Option<String>,
    pub next_run_at: Option<String>,
    pub created_from_run_id: Option<String>,
    pub thread_id: Option<String>,
    #[serde(default)]
    pub queued_trigger: bool,
    pub created_at: String,
    pub updated_at: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RoutineRunRow {
    pub id: String,
    pub routine_id: String,
    pub run_id: Option<String>,
    pub triggered_at: String,
    pub finished_at: Option<String>,
    pub gate_outcome: String,
    pub notify_outcome: String,
    pub status: String,
    pub result_hash: Option<String>,
    pub summary: String,
    pub error: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CreateRoutineInput {
    pub user_id: String,
    pub bot_id: String,
    pub title_sentence: String,
    pub trigger_kind: String,
    pub schedule: String,
    pub recipe_id: String,
    pub slots_json: String,
    pub mode: String,
    pub watch_query_json: String,
    pub quiet_hours: String,
    pub missed_policy: RoutineMissedPolicy,
    pub overlap_policy: RoutineOverlapPolicy,
    pub run_location: RoutineRunLocation,
    pub until_at: Option<String>,
    pub next_run_at: Option<String>,
    pub created_from_run_id: Option<String>,
    pub thread_id: Option<String>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct PatchRoutineInput {
    pub enabled: Option<bool>,
    pub schedule: Option<String>,
    pub quiet_hours: Option<String>,
    pub mode: Option<String>,
    pub missed_policy: Option<RoutineMissedPolicy>,
    pub overlap_policy: Option<RoutineOverlapPolicy>,
    pub run_location: Option<RoutineRunLocation>,
    pub until_at: Option<Option<String>>,
    pub next_run_at: Option<Option<String>>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RingInboxRow {
    pub item_id: String,
    pub user_id: String,
    pub tab: String,
    pub source: String,
    pub thread_id: Option<String>,
    pub run_id: Option<String>,
    pub routine_id: Option<String>,
    pub card_id: Option<String>,
    pub title: String,
    pub summary: String,
    pub ref_json: String,
    pub read_at: Option<String>,
    pub resolved_at: Option<String>,
    pub created_at: String,
}
