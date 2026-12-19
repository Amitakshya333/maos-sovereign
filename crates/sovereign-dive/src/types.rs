use serde::{Deserialize, Serialize};
use std::fmt;
use uuid::Uuid;

/// Opaque single-use identifier minted by [`crate::Desktop::observe`].
///
/// Implementations must consume an `ObsId` *before* injecting any OS side
/// effect so stale or retried calls can never replay an action.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct ObsId(String);

impl ObsId {
    pub fn mint() -> Self {
        Self(format!("obs_{}", Uuid::new_v4().simple()))
    }

    pub fn from_raw(raw: impl Into<String>) -> Self {
        Self(raw.into())
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl fmt::Display for ObsId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

/// Identity of a single bound target top-level window.
///
/// Never identify a target by bare PID alone: PIDs are recycled, so Dive
/// binds `(pid, start_time_100ns, hwnd)` (matching Freefall's rule).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct Target {
    pub pid: u32,
    /// Process creation timestamp in 100-nanosecond intervals (Windows FILETIME).
    pub start_time_100ns: u64,
    /// Top-level window handle (`HWND` cast to `usize`).
    pub hwnd: usize,
}

impl Target {
    pub fn new(pid: u32, start_time_100ns: u64, hwnd: usize) -> Self {
        Self {
            pid,
            start_time_100ns,
            hwnd,
        }
    }
}

/// Rectangle in pixel coordinates (frame space on [`AxElement`], or screen space
/// when explicitly noted).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct Rect {
    pub x: i32,
    pub y: i32,
    pub w: i32,
    pub h: i32,
}

impl Rect {
    pub fn new(x: i32, y: i32, w: i32, h: i32) -> Self {
        Self { x, y, w, h }
    }

    pub fn right(&self) -> i32 {
        self.x.saturating_add(self.w)
    }

    pub fn bottom(&self) -> i32 {
        self.y.saturating_add(self.h)
    }

    pub fn contains(&self, px: i32, py: i32) -> bool {
        self.w > 0 && self.h > 0 && px >= self.x && px < self.right() && py >= self.y && py < self.bottom()
    }

    pub fn center(&self) -> (i32, i32) {
        (self.x + self.w / 2, self.y + self.h / 2)
    }
}

/// Normalized UI Automation element exposed to the model as `#N`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AxElement {
    /// 1-based `#N` identifier scoped to a single [`Observation`].
    pub id: u32,
    pub role: String,
    pub name: String,
    /// Redacted preview for non-password editable fields only. Always `None`
    /// when `is_password` is `true` (fail-closed).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub value_preview: Option<String>,
    pub is_password: bool,
    pub enabled: bool,
    /// Bounding box in the sent frame's pixel coordinates.
    pub rect: Rect,
    #[serde(default)]
    pub in_dialog: bool,
    #[serde(default)]
    pub patterns: Vec<String>,
}

/// Execution mode for a Dive run (PLAN §2).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Mode {
    DryRun,
    Background,
    Drive,
}

impl Mode {
    pub fn as_str(&self) -> &'static str {
        match self {
            Mode::DryRun => "dry_run",
            Mode::Background => "background",
            Mode::Drive => "drive",
        }
    }
}

/// Result of waiting for visual settle after an action.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(tag = "status", rename_all = "snake_case")]
pub enum Settle {
    Changed { changed_ratio: f32 },
    Unchanged { changed_ratio: f32 },
}

impl Settle {
    pub fn is_changed(&self) -> bool {
        matches!(self, Settle::Changed { .. })
    }
}

/// Outcome returned by [`crate::Desktop::act`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "outcome", rename_all = "snake_case")]
pub enum ActOutcome {
    /// Action dispatched via the named backend (`uia_invoke`, `uia_set_value`,
    /// `send_input`, `shell_open`, etc.). Dispatch is not proof of task success.
    Applied { via: String, verified: bool },
    /// Dry-run simulation; nothing touched the OS.
    DryRun { description: String },
    /// Refused before any OS side effect.
    Refused { code: String, reason: String },
    /// Partial OS dispatch occurred; caller must NOT retry automatically.
    OutcomeUnknown {
        released_keys: Vec<String>,
        reason: String,
    },
    /// Observation expired, foreground changed, or `#N` drifted past ±1 px.
    StaleTarget { reason: String },
    /// Model requested an owner clarification card.
    NeedQuestion { question: String },
    /// Status message emitted to the Island.
    Said { text: String },
    /// Model requested a zoomed crop for the next turn.
    Inspect { x: i32, y: i32, w: i32, h: i32 },
    /// Model claimed task completion (still verified independently).
    Done { summary: String },
    /// Model claimed the task could not be completed.
    Fail { reason: String },
}

/// Snapshot returned by [`crate::Desktop::observe`].
///
/// `frame_jpeg` is held **in memory only** and intentionally omitted from
/// `Debug` output so screenshot pixels never leak into logs or audit traces.
#[derive(Clone, PartialEq, Serialize, Deserialize)]
pub struct Observation {
    pub obs_id: ObsId,
    pub target: Target,
    /// Monotonic or Unix-epoch millisecond timestamp at capture time.
    pub captured_at_ms: u64,
    /// JPEG bytes of the resized frame (long edge ≤ 1280, both sides multiples
    /// of 28). Password rectangles must already be blacked out before encoding.
    #[serde(skip)]
    pub frame_jpeg: Vec<u8>,
    pub frame_width: u32,
    pub frame_height: u32,
    pub physical_left: i32,
    pub physical_top: i32,
    pub physical_width: u32,
    pub physical_height: u32,
    pub dpi_scale: f32,
    pub foreground_hwnd: usize,
    pub elements: Vec<AxElement>,
    pub password_rects_redacted: u32,
}

impl fmt::Debug for Observation {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Observation")
            .field("obs_id", &self.obs_id)
            .field("target", &self.target)
            .field("captured_at_ms", &self.captured_at_ms)
            .field("frame_jpeg_bytes", &self.frame_jpeg.len())
            .field("frame_width", &self.frame_width)
            .field("frame_height", &self.frame_height)
            .field("physical_left", &self.physical_left)
            .field("physical_top", &self.physical_top)
            .field("physical_width", &self.physical_width)
            .field("physical_height", &self.physical_height)
            .field("dpi_scale", &self.dpi_scale)
            .field("foreground_hwnd", &self.foreground_hwnd)
            .field("element_count", &self.elements.len())
            .field("password_rects_redacted", &self.password_rects_redacted)
            .finish()
    }
}

impl Observation {
    /// Convert a coordinate in the sent frame's pixel space back to physical
    /// virtual-screen coordinates (per-monitor DPI v2).
    pub fn frame_to_physical(&self, fx: i32, fy: i32) -> (i32, i32) {
        if self.frame_width == 0 || self.frame_height == 0 {
            return (self.physical_left + fx, self.physical_top + fy);
        }
        let px = self.physical_left
            + ((fx as i64 * self.physical_width as i64) / self.frame_width as i64) as i32;
        let py = self.physical_top
            + ((fy as i64 * self.physical_height as i64) / self.frame_height as i64) as i32;
        (px, py)
    }

    pub fn element(&self, id: u32) -> Option<&AxElement> {
        self.elements.iter().find(|e| e.id == id)
    }
}
