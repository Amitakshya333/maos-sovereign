// Copyright (c) 2026 Freefall contributors
// Licensed under the MIT License (see LICENSE in upstream repository).
// ported from walidboulanouar/freefall@67d375713405aab12cea4bc5eadab121d822af71:clients/windows/src/win/ax.rs
// ported from walidboulanouar/freefall@67d375713405aab12cea4bc5eadab121d822af71:clients/windows/src/uia.rs
// ported from walidboulanouar/freefall@67d375713405aab12cea4bc5eadab121d822af71:clients/windows/src/win/probe.rs

//! Windows UI Automation cached subtree walk on a dedicated COM thread.
//!
//! Safety invariants:
//! - Single `TreeScope_Subtree` cache request; `ValuePattern.Value` is never cached.
//! - `is_password` unknown defaults to `true` (fail-closed); `value_preview` is always `None`
//!   for password fields and anything under a password element.
//! - Prompt element list is capped at 300 rows; `password_rects` are returned uncapped so
//!   pixel redaction can never miss an off-cap password field.
//! - MAOS-owned windows/PIDs are excluded with `DiveError::MaosWindowExcluded`.
//! - Walk failure or timeout returns `DiveError::UiaUnavailable` (frame held, never sent).

use crate::desktop::{DiveError, DiveResult};
use crate::types::{AxElement, Rect, Target};
use std::ffi::c_void;
use std::sync::mpsc;
use std::thread;
use std::time::Duration;
use windows::core::BOOL;
use windows::Win32::Foundation::{CloseHandle, FILETIME, HANDLE, HWND, LPARAM, WAIT_TIMEOUT};
use windows::Win32::Graphics::Dwm::{DwmGetWindowAttribute, DWMWA_CLOAKED};
use windows::Win32::System::Com::{
    CoCreateInstance, CoInitializeEx, CoUninitialize, CLSCTX_INPROC_SERVER, COINIT_MULTITHREADED,
};
use windows::Win32::System::Threading::{
    GetProcessTimes, OpenProcess, QueryFullProcessImageNameW, TerminateProcess, WaitForSingleObject,
    PROCESS_QUERY_LIMITED_INFORMATION, PROCESS_SYNCHRONIZE, PROCESS_TERMINATE,
};
use windows::Win32::UI::Accessibility::{
    CUIAutomation, IUIAutomation, IUIAutomationCacheRequest, IUIAutomationElement,
    IUIAutomationExpandCollapsePattern, IUIAutomationInvokePattern,
    IUIAutomationLegacyIAccessiblePattern, IUIAutomationSelectionItemPattern,
    IUIAutomationTogglePattern, IUIAutomationValuePattern, TreeScope_Subtree,
    UIA_AutomationIdPropertyId, UIA_BoundingRectanglePropertyId, UIA_ClassNamePropertyId,
    UIA_ControlTypePropertyId, UIA_ExpandCollapsePatternId, UIA_HelpTextPropertyId,
    UIA_InvokePatternId, UIA_IsDialogPropertyId, UIA_IsEnabledPropertyId, UIA_IsPasswordPropertyId,
    UIA_LegacyIAccessiblePatternId, UIA_NamePropertyId, UIA_ProcessIdPropertyId,
    UIA_SelectionItemPatternId, UIA_TogglePatternId, UIA_ValuePatternId,
    UIA_WindowIsModalPropertyId, UIA_PROPERTY_ID,
};
use windows::Win32::UI::WindowsAndMessaging::{
    EnumChildWindows, EnumWindows, GetClassNameW, GetForegroundWindow, GetWindowLongW,
    GetWindowTextW, GetWindowThreadProcessId, IsIconic, IsWindow, IsWindowVisible, PostMessageW,
    SetForegroundWindow, ShowWindow, GWL_EXSTYLE, SW_RESTORE, WM_CLOSE, WS_EX_NOACTIVATE,
    WS_EX_TOOLWINDOW,
};

pub const MAX_PROMPT_ELEMENTS: usize = 300;
pub const MAX_VALUE_CHARS: usize = 200;
pub const MAX_UIA_NODES: usize = 3000;
pub const MAX_UIA_DEPTH: usize = 40;
pub const DEFAULT_UIA_TIMEOUT: Duration = Duration::from_millis(4000);

const DIALOG_CLASS: &str = "#32770";
const FRAME_HOST_CLASS: &str = "ApplicationFrameWindow";
const CORE_WINDOW_CLASS: &str = "Windows.UI.Core.CoreWindow";
/// Chromium renderer subwindow class marker (`Chrome_RenderWidgetHostHWND`).
/// The page content UIA tree hangs under this HWND, NOT under the top-level
/// browser window element — a subtree cache walk from the top HWND only ever
/// sees browser chrome until Chromium decides to graft the renderer tree in.
const RENDERER_CLASS_MARKER: &str = "RenderWidgetHostHWND";

/// UIA control type identifiers.
pub mod control {
    pub const BUTTON: i32 = 50000;
    pub const CHECK_BOX: i32 = 50002;
    pub const COMBO_BOX: i32 = 50003;
    pub const EDIT: i32 = 50004;
    pub const HYPERLINK: i32 = 50005;
    pub const IMAGE: i32 = 50006;
    pub const LIST_ITEM: i32 = 50007;
    pub const MENU_ITEM: i32 = 50011;
    pub const RADIO_BUTTON: i32 = 50013;
    pub const SLIDER: i32 = 50015;
    pub const SPINNER: i32 = 50016;
    pub const TAB_ITEM: i32 = 50019;
    pub const TEXT: i32 = 50020;
    pub const TREE_ITEM: i32 = 50024;
    pub const DATA_ITEM: i32 = 50029;
    pub const DOCUMENT: i32 = 50030;
    pub const SPLIT_BUTTON: i32 = 50031;
    pub const WINDOW: i32 = 50032;
}

/// UIA property identifiers cached in one subtree request (value intentionally omitted).
const CACHED_PROPERTIES: [UIA_PROPERTY_ID; 8] = [
    UIA_BoundingRectanglePropertyId,
    UIA_ProcessIdPropertyId,
    UIA_ControlTypePropertyId,
    UIA_NamePropertyId,
    UIA_IsEnabledPropertyId,
    UIA_AutomationIdPropertyId,
    UIA_HelpTextPropertyId,
    UIA_IsPasswordPropertyId,
];

const OPTIONAL_DIALOG_PROPERTIES: [UIA_PROPERTY_ID; 3] = [
    UIA_ClassNamePropertyId,
    UIA_WindowIsModalPropertyId,
    UIA_IsDialogPropertyId,
];

/// Map UIA control type id to normalized Dive role name.
pub fn role_name(control_type: i32) -> &'static str {
    use control::*;
    match control_type {
        BUTTON | SPLIT_BUTTON => "button",
        EDIT => "field",
        DOCUMENT => "document",
        HYPERLINK => "link",
        TAB_ITEM => "tab",
        MENU_ITEM => "menuitem",
        DATA_ITEM => "cell",
        LIST_ITEM | TREE_ITEM => "row",
        CHECK_BOX => "checkbox",
        RADIO_BUTTON => "radio",
        COMBO_BOX => "combobox",
        SLIDER | SPINNER => "slider",
        TEXT => "text",
        IMAGE => "image",
        WINDOW => "window",
        _ => "group",
    }
}

/// ValuePreview is read only for plain editable text fields and never for passwords.
pub fn reads_value(control_type: i32, is_password: bool, under_password: bool) -> bool {
    !is_password && !under_password && matches!(control_type, control::EDIT | control::COMBO_BOX)
}

fn clip_value(v: &str) -> String {
    v.chars().take(MAX_VALUE_CHARS).collect()
}

fn is_dialog_node(node: &UiaRawNode) -> bool {
    node.is_dialog
        || node.is_modal
        || (node.control_type == control::WINDOW && node.class_name == DIALOG_CLASS)
}

/// Raw cached node extracted from `IUIAutomationElement` on the COM thread.
#[derive(Debug, Clone)]
pub struct UiaRawNode {
    pub control_type: i32,
    pub name: String,
    pub automation_id: String,
    pub help_text: String,
    pub value: Option<String>,
    pub is_enabled: bool,
    pub is_password: bool,
    pub process_id: u32,
    pub screen_rect: Rect,
    pub class_name: String,
    pub is_dialog: bool,
    pub is_modal: bool,
    pub patterns: Vec<String>,
    pub children: Vec<UiaRawNode>,
}

impl Default for UiaRawNode {
    fn default() -> Self {
        Self {
            control_type: 0,
            name: String::new(),
            automation_id: String::new(),
            help_text: String::new(),
            value: None,
            is_enabled: false,
            is_password: true, // fail-closed default
            process_id: 0,
            screen_rect: Rect::new(0, 0, 0, 0),
            class_name: String::new(),
            is_dialog: false,
            is_modal: false,
            patterns: Vec::new(),
            children: Vec::new(),
        }
    }
}

/// Normalized UIA snapshot: prompt elements capped at 300, password rects uncapped.
#[derive(Debug, Clone)]
pub struct UiaSnapshot {
    pub elements: Vec<AxElement>,
    pub password_rects: Vec<Rect>,
    pub truncated: bool,
}

/// True when `pid` belongs to the current MAOS daemon process or an excluded MAOS PID.
pub fn is_excluded_pid(pid: u32, excluded_pids: &[u32]) -> bool {
    pid == std::process::id() || excluded_pids.contains(&pid)
}

/// Inverse of [`crate::Observation::frame_to_physical`]: map a physical screen rectangle
/// into the resized frame's pixel coordinates.
pub fn map_screen_rect_to_frame(
    screen: Rect,
    phys_left: i32,
    phys_top: i32,
    phys_w: u32,
    phys_h: u32,
    frame_w: u32,
    frame_h: u32,
) -> Rect {
    if phys_w == 0 || phys_h == 0 || frame_w == 0 || frame_h == 0 {
        return Rect::new(0, 0, 0, 0);
    }
    let sx = frame_w as f64 / phys_w as f64;
    let sy = frame_h as f64 / phys_h as f64;
    let x = ((screen.x - phys_left) as f64 * sx).round() as i32;
    let y = ((screen.y - phys_top) as f64 * sy).round() as i32;
    let w = (screen.w as f64 * sx).round() as i32;
    let h = (screen.h as f64 * sy).round() as i32;
    Rect::new(x, y, w.max(0), h.max(0))
}

fn is_promotable_control(control_type: i32) -> bool {
    use control::*;
    matches!(
        control_type,
        BUTTON
            | SPLIT_BUTTON
            | EDIT
            | DOCUMENT
            | HYPERLINK
            | TAB_ITEM
            | MENU_ITEM
            | DATA_ITEM
            | LIST_ITEM
            | TREE_ITEM
            | CHECK_BOX
            | RADIO_BUTTON
            | COMBO_BOX
            | SLIDER
            | SPINNER
            | TEXT
    )
}

/// Normalize a raw UIA tree into capped `#N` [`AxElement`] rows plus uncapped
/// physical `password_rects` for pixel blackout. Rejects MAOS-owned targets.
#[allow(clippy::too_many_arguments)]
pub fn normalize_uia_tree(
    roots: &[UiaRawNode],
    target: Target,
    excluded_pids: &[u32],
    phys_left: i32,
    phys_top: i32,
    phys_w: u32,
    phys_h: u32,
    frame_w: u32,
    frame_h: u32,
) -> DiveResult<UiaSnapshot> {
    if is_excluded_pid(target.pid, excluded_pids) {
        return Err(DiveError::MaosWindowExcluded);
    }

    let mut elements = Vec::new();
    let mut password_rects = Vec::new();
    let mut truncated = false;
    // Chromium renderer roots can overlap the top-level tree on some builds:
    // dedupe identical elements/rects so the prompt table never double-lists.
    let mut seen_elements: std::collections::HashSet<(String, String, i32, i32, i32, i32)> =
        std::collections::HashSet::new();
    let mut seen_rects: std::collections::HashSet<(i32, i32, i32, i32)> =
        std::collections::HashSet::new();

    #[allow(clippy::too_many_arguments)]
    fn walk(
        node: &UiaRawNode,
        under_password: bool,
        in_dialog: bool,
        target: Target,
        excluded_pids: &[u32],
        phys_left: i32,
        phys_top: i32,
        phys_w: u32,
        phys_h: u32,
        frame_w: u32,
        frame_h: u32,
        elements: &mut Vec<AxElement>,
        password_rects: &mut Vec<Rect>,
        truncated: &mut bool,
        seen_elements: &mut std::collections::HashSet<(String, String, i32, i32, i32, i32)>,
        seen_rects: &mut std::collections::HashSet<(i32, i32, i32, i32)>,
    ) {
        if node.process_id != 0 && is_excluded_pid(node.process_id, excluded_pids) {
            return;
        }
        // Only expose elements owned by the bound target process (or zero/unspecified in tests).
        if node.process_id != 0 && node.process_id != target.pid {
            return;
        }

        let secure = node.is_password || under_password;
        if secure && node.screen_rect.w > 0 && node.screen_rect.h > 0 {
            let k = (
                node.screen_rect.x,
                node.screen_rect.y,
                node.screen_rect.w,
                node.screen_rect.h,
            );
            if seen_rects.insert(k) {
                password_rects.push(node.screen_rect);
            }
        }

        let here_dialog = in_dialog || (!secure && is_dialog_node(node));
        let has_bounds = node.screen_rect.w > 0 && node.screen_rect.h > 0;
        let has_label = !node.name.trim().is_empty()
            || !node.help_text.trim().is_empty()
            || !node.automation_id.trim().is_empty();

        if has_bounds && is_promotable_control(node.control_type) && (has_label || secure) {
            let dedupe_key = (
                role_name(node.control_type).to_string(),
                if !node.name.trim().is_empty() {
                    node.name.trim().to_string()
                } else if !node.help_text.trim().is_empty() {
                    node.help_text.trim().to_string()
                } else {
                    node.automation_id.trim().to_string()
                },
                node.screen_rect.x,
                node.screen_rect.y,
                node.screen_rect.w,
                node.screen_rect.h,
            );
            if seen_elements.insert(dedupe_key) {
                if elements.len() < MAX_PROMPT_ELEMENTS {
                let id = (elements.len() + 1) as u32;
                let value_preview = if secure {
                    None
                } else {
                    node.value
                        .as_deref()
                        .filter(|_| {
                            reads_value(node.control_type, node.is_password, under_password)
                        })
                        .map(clip_value)
                };
                let label = if !node.name.trim().is_empty() {
                    node.name.trim().to_string()
                } else if !node.help_text.trim().is_empty() {
                    node.help_text.trim().to_string()
                } else {
                    node.automation_id.trim().to_string()
                };
                elements.push(AxElement {
                    id,
                    role: role_name(node.control_type).to_string(),
                    name: label,
                    value_preview,
                    is_password: secure,
                    enabled: node.is_enabled,
                    rect: map_screen_rect_to_frame(
                        node.screen_rect,
                        phys_left,
                        phys_top,
                        phys_w,
                        phys_h,
                        frame_w,
                        frame_h,
                    ),
                    in_dialog: here_dialog,
                    patterns: node.patterns.clone(),
                });
                } else {
                    *truncated = true;
                }
            }
        }

        // Still recurse under password containers so nested password rects are collected
        // even though no child text/value is ever exposed.
        for child in &node.children {
            walk(
                child,
                secure,
                here_dialog,
                target,
                excluded_pids,
                phys_left,
                phys_top,
                phys_w,
                phys_h,
                frame_w,
                frame_h,
                elements,
                password_rects,
                truncated,
                seen_elements,
                seen_rects,
            );
        }
    }

    for root in roots {
        walk(
            root,
            false,
            false,
            target,
            excluded_pids,
            phys_left,
            phys_top,
            phys_w,
            phys_h,
            frame_w,
            frame_h,
            &mut elements,
            &mut password_rects,
            &mut truncated,
            &mut seen_elements,
            &mut seen_rects,
        );
    }

    Ok(UiaSnapshot {
        elements,
        password_rects,
        truncated,
    })
}

struct ProcessHandle(HANDLE);

impl Drop for ProcessHandle {
    fn drop(&mut self) {
        // SAFETY: Handle came from OpenProcess and is closed once.
        unsafe {
            let _ = CloseHandle(self.0);
        }
    }
}

/// Process creation time in 100-ns FILETIME ticks, or `None` if gone/exited.
pub fn process_start_time(pid: u32) -> Option<u64> {
    if pid == 0 {
        return None;
    }
    // SAFETY: Limited query + synchronize handle closed by ProcessHandle::drop.
    let proc_handle = unsafe {
        OpenProcess(
            PROCESS_QUERY_LIMITED_INFORMATION | PROCESS_SYNCHRONIZE,
            false,
            pid,
        )
    }
    .ok()
    .map(ProcessHandle)?;
    // SAFETY: Zero-timeout poll detects exited processes.
    if unsafe { WaitForSingleObject(proc_handle.0, 0) } != WAIT_TIMEOUT {
        return None;
    }
    let (mut created, mut exited, mut kernel, mut user) = (
        FILETIME::default(),
        FILETIME::default(),
        FILETIME::default(),
        FILETIME::default(),
    );
    // SAFETY: Valid out pointers for GetProcessTimes.
    unsafe {
        GetProcessTimes(
            proc_handle.0,
            &mut created,
            &mut exited,
            &mut kernel,
            &mut user,
        )
    }
    .ok()?;
    let ticks = (u64::from(created.dwHighDateTime) << 32) | u64::from(created.dwLowDateTime);
    (ticks != 0).then_some(ticks)
}

fn hwnd_from_usize(raw: usize) -> HWND {
    HWND(raw as *mut c_void)
}

fn pid_of(hwnd: HWND) -> u32 {
    let mut pid = 0u32;
    // SAFETY: Valid out pointer; invalid hwnd yields pid 0.
    unsafe {
        GetWindowThreadProcessId(hwnd, Some(&mut pid));
    }
    pid
}

fn class_name_of(hwnd: HWND) -> String {
    let mut buf = [0u16; 256];
    // SAFETY: Valid buffer; stale hwnd yields 0 chars.
    let n = unsafe { GetClassNameW(hwnd, &mut buf) };
    String::from_utf16_lossy(&buf[..n.max(0) as usize])
}

unsafe extern "system" fn collect_child_hwnds(hwnd: HWND, lparam: LPARAM) -> BOOL {
    // SAFETY: `lparam` points to Vec<HWND> alive for the EnumChildWindows call.
    let out = unsafe { &mut *(lparam.0 as *mut Vec<HWND>) };
    out.push(hwnd);
    BOOL(1)
}

/// For UWP/WinUI Store apps hosted inside `ApplicationFrameWindow`, locate the
/// inner `Windows.UI.Core.CoreWindow` belonging to the actual app process.
pub fn resolve_uia_root(hwnd: usize) -> (u32, usize) {
    let h = hwnd_from_usize(hwnd);
    let host_pid = pid_of(h);
    if class_name_of(h) != FRAME_HOST_CLASS {
        return (host_pid, hwnd);
    }
    let mut children = Vec::<HWND>::new();
    // SAFETY: `children` outlives EnumChildWindows.
    let _ = unsafe {
        EnumChildWindows(
            Some(h),
            Some(collect_child_hwnds),
            LPARAM((&mut children as *mut Vec<HWND>) as isize),
        )
    };
    for child in children {
        let c_pid = pid_of(child);
        if c_pid != 0 && c_pid != host_pid && class_name_of(child) == CORE_WINDOW_CLASS {
            return (c_pid, child.0 as usize);
        }
    }
    (host_pid, hwnd)
}

/// Child HWNDs of Chromium/Electron windows hosting the web renderer
/// (`Chrome_RenderWidgetHostHWND`). Building a UIA cache from the renderer
/// HWND forces Chromium to construct its accessibility tree synchronously;
/// the top-level window's cached subtree otherwise contains only browser
/// chrome (tabs/toolbar) and intermittently grafts the page tree only after
/// focus/paint races — the flake behind `elements=4, redacted=0` reruns.
fn find_renderer_hwnds(hwnd: usize) -> Vec<usize> {
    let h = hwnd_from_usize(hwnd);
    let mut children = Vec::<HWND>::new();
    // SAFETY: `children` outlives EnumChildWindows.
    let _ = unsafe {
        EnumChildWindows(
            Some(h),
            Some(collect_child_hwnds),
            LPARAM((&mut children as *mut Vec<HWND>) as isize),
        )
    };
    children
        .into_iter()
        .filter(|c| class_name_of(*c).contains(RENDERER_CLASS_MARKER))
        .map(|c| c.0 as usize)
        .collect()
}

/// Current foreground top-level HWND (0 when none). Safe wrapper for
/// callers in `forbid(unsafe_code)` crates.
pub fn foreground_hwnd() -> usize {
    // SAFETY: GetForegroundWindow is a plain query with no ownership rules.
    unsafe { GetForegroundWindow().0 as usize }
}

fn is_window_cloaked(hwnd: HWND) -> bool {
    let mut cloaked: u32 = 0;
    // SAFETY: Plain DWM attribute query with valid stack u32 output buffer.
    let hr = unsafe {
        DwmGetWindowAttribute(
            hwnd,
            DWMWA_CLOAKED,
            (&mut cloaked as *mut u32).cast(),
            std::mem::size_of::<u32>() as u32,
        )
    };
    hr.is_ok() && cloaked != 0
}

unsafe extern "system" fn collect_top_hwnds(hwnd: HWND, lparam: LPARAM) -> BOOL {
    // SAFETY: `lparam` points to Vec<HWND> alive for the EnumWindows call.
    let out = unsafe { &mut *(lparam.0 as *mut Vec<HWND>) };
    // SAFETY: Plain visibility query on enumerated HWND.
    if unsafe { IsWindowVisible(hwnd) }.as_bool() && !is_window_cloaked(hwnd) {
        out.push(hwnd);
    }
    BOOL(1)
}

fn visible_top_hwnds() -> Vec<HWND> {
    let mut hwnds = Vec::<HWND>::new();
    // SAFETY: `hwnds` outlives the synchronous EnumWindows call.
    let _ = unsafe {
        EnumWindows(
            Some(collect_top_hwnds),
            LPARAM((&mut hwnds as *mut Vec<HWND>) as isize),
        )
    };
    hwnds
}

/// Summary of a visible, eligible top-level window for Dive target selection.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TargetWindowInfo {
    pub hwnd: usize,
    pub pid: u32,
    pub app: String,
    pub title: String,
}

/// Returns true for non-interactive overlay / floating tool windows that should
/// never appear in the Dive target picker.
pub fn is_excluded_window_style(ex_style: u32) -> bool {
    (ex_style & (WS_EX_TOOLWINDOW.0 | WS_EX_NOACTIVATE.0)) != 0
}

/// Enumerate visible, non-cloaked top-level windows with a title, skipping
/// shell chrome (`Shell_TrayWnd`, `Progman`, `WorkerW`, etc.), tool/overlay
/// windows (`WS_EX_TOOLWINDOW`, `WS_EX_NOACTIVATE`), and `excluded_pids`.
pub fn list_target_windows(excluded_pids: &[u32]) -> Vec<TargetWindowInfo> {
    let mut out = Vec::new();
    for h in visible_top_hwnds() {
        let raw = h.0 as usize;
        // SAFETY: Read-only extended style query on a visible enumerated HWND.
        let ex_style = unsafe { GetWindowLongW(h, GWL_EXSTYLE) } as u32;
        if is_excluded_window_style(ex_style) {
            continue;
        }
        let cls = class_name_of(h);
        if matches!(
            cls.as_str(),
            "Shell_TrayWnd"
                | "Shell_SecondaryTrayWnd"
                | "Progman"
                | "WorkerW"
                | "Windows.UI.Core.CoreWindow"
                | "NotifyIconOverflowWindow"
        ) {
            continue;
        }
        let title = window_title(raw).trim().to_owned();
        if title.is_empty() {
            continue;
        }
        let pid = window_app_pid(raw);
        if pid == 0 || is_excluded_pid(pid, excluded_pids) {
            continue;
        }
        let app = process_exe_basename(pid).unwrap_or_default();
        if app.is_empty() {
            continue;
        }
        out.push(TargetWindowInfo {
            hwnd: raw,
            pid,
            app,
            title,
        });
    }
    out
}

/// Window title for `hwnd`, or empty string if unavailable.
pub fn window_title(hwnd: usize) -> String {
    if hwnd == 0 {
        return String::new();
    }
    let mut buf = [0u16; 512];
    // SAFETY: Valid buffer; invalid hwnd yields 0 chars.
    let n = unsafe { GetWindowTextW(hwnd_from_usize(hwnd), &mut buf) };
    String::from_utf16_lossy(&buf[..n.max(0) as usize])
}

/// Find the first visible top-level window belonging to `pid`.
pub fn find_window_by_pid(pid: u32) -> Option<usize> {
    if pid == 0 {
        return None;
    }
    visible_top_hwnds()
        .into_iter()
        .find(|h| pid_of(*h) == pid)
        .map(|h| h.0 as usize)
}

/// Window class name for `hwnd`, or empty string if unavailable.
pub fn window_class(hwnd: usize) -> String {
    if hwnd == 0 {
        return String::new();
    }
    class_name_of(hwnd_from_usize(hwnd))
}

/// Process ID owning `hwnd` (uses `resolve_uia_root` so UWP Store apps return the app PID,
/// not `ApplicationFrameHost.exe`).
pub fn window_app_pid(hwnd: usize) -> u32 {
    if hwnd == 0 {
        return 0;
    }
    resolve_uia_root(hwnd).0
}

/// Returns `true` when `hwnd` is currently minimized (`IsIconic`).
pub fn is_window_minimized(hwnd: usize) -> bool {
    if hwnd == 0 {
        return false;
    }
    // SAFETY: Plain read-only window state query on an HWND.
    unsafe { IsIconic(hwnd_from_usize(hwnd)) }.as_bool()
}

/// Return all visible top-level windows matching `target_app`:
/// - `explorer`: matches class `CabinetWClass` ONLY (never `Shell_TrayWnd` taskbar or `Progman` desktop).
/// - UWP apps (`CalculatorApp`, `SystemSettings`): matches inner `CoreWindow` exe basename via
///   `resolve_uia_root` (with title fallback for `ApplicationFrameWindow`).
/// - All other apps (e.g. `Notepad`): matches exe basename (case-insensitive, ignoring `.exe`).
pub fn find_matching_windows(target_app: &str) -> Vec<usize> {
    let want = target_app
        .trim()
        .to_ascii_lowercase()
        .trim_end_matches(".exe")
        .to_owned();
    if want.is_empty() {
        return Vec::new();
    }
    let mut out = Vec::new();
    for h in visible_top_hwnds() {
        let raw = h.0 as usize;
        let cls = class_name_of(h);
        if want == "explorer" {
            if cls == "CabinetWClass" {
                out.push(raw);
            }
            continue;
        }
        let (app_pid, _) = resolve_uia_root(raw);
        let top_pid = pid_of(h);
        let exe_match = [app_pid, top_pid].into_iter().any(|p| {
            process_exe_basename(p).is_some_and(|b| {
                b.to_ascii_lowercase().trim_end_matches(".exe") == want
            })
        });
        if exe_match {
            out.push(raw);
            continue;
        }
        if cls == FRAME_HOST_CLASS {
            let title = window_title(raw).to_ascii_lowercase();
            let title_match = (matches!(want.as_str(), "calculatorapp" | "calc" | "calculator")
                && title.contains("calculator"))
                || (want == "systemsettings" && title.contains("settings"));
            if title_match {
                out.push(raw);
            }
        }
    }
    // Prefer non-minimized windows first so capture never picks a guaranteed
    // IsIconic window ahead of a live visible one.
    out.sort_by_key(|&h| is_window_minimized(h));
    out
}

/// Find the first visible top-level window matching `exe_needle` using [`find_matching_windows`].
pub fn find_window_by_exe(exe_needle: &str) -> Option<usize> {
    find_matching_windows(exe_needle).into_iter().next()
}

/// Restore (if minimized) and attempt to bring `hwnd` to the foreground.
/// Returns `true` when Windows actually made `hwnd` the foreground window.
pub fn focus_window(hwnd: usize) -> bool {
    if hwnd == 0 {
        return false;
    }
    let h = hwnd_from_usize(hwnd);
    // SAFETY: Standard window restore + foreground focus calls.
    unsafe {
        let _ = ShowWindow(h, SW_RESTORE);
        let _ = SetForegroundWindow(h);
    }
    foreground_hwnd() == hwnd
}

/// Close a window we own via `WM_CLOSE`, waiting up to `grace` before terminating
/// its owning PID (only safe for windows confirmed newly created by the caller).
/// Prefers the real window app PID (`window_app_pid(hwnd)`) when it matches `expected_app`,
/// and NEVER terminates `explorer.exe` or `ApplicationFrameHost.exe`.
pub fn close_owned_window(
    hwnd: usize,
    expected_app: Option<&str>,
    fallback_pid: Option<u32>,
    grace: Duration,
) {
    if hwnd != 0 {
        let h = hwnd_from_usize(hwnd);
        // SAFETY: Sending WM_CLOSE to an owned top-level window.
        let _ = unsafe { PostMessageW(Some(h), WM_CLOSE, windows::Win32::Foundation::WPARAM(0), LPARAM(0)) };
        let deadline = std::time::Instant::now() + grace;
        while std::time::Instant::now() < deadline {
            // SAFETY: Plain validity check on HWND.
            if !unsafe { IsWindow(Some(h)) }.as_bool() {
                return;
            }
            thread::sleep(Duration::from_millis(100));
        }
    }
    let app_pid = (hwnd != 0).then(|| window_app_pid(hwnd)).filter(|p| *p != 0);
    let candidate = app_pid.or_else(|| fallback_pid.filter(|p| *p != 0));
    if let Some(pid) = candidate {
        let Some(base) = process_exe_basename(pid) else {
            return;
        };
        let lower = base.to_ascii_lowercase();
        let stem = lower.trim_end_matches(".exe");
        // Never terminate shared Windows shell/UWP frame hosts.
        if matches!(stem, "explorer" | "applicationframehost") {
            return;
        }
        if let Some(want) = expected_app {
            let want_lower = want.trim().to_ascii_lowercase();
            let want_stem = want_lower.trim_end_matches(".exe");
            let calc_alias = matches!(want_stem, "calculatorapp" | "calc" | "calculator")
                && matches!(stem, "calculatorapp" | "calc" | "calculator");
            if stem != want_stem && !calc_alias {
                return;
            }
        }
        // SAFETY: Limited terminate handle on an eval-owned child process, closed via ProcessHandle drop.
        if let Ok(handle) = unsafe { OpenProcess(PROCESS_TERMINATE, false, pid) } {
            let guard = ProcessHandle(handle);
            // SAFETY: Terminating the eval-owned process after WM_CLOSE grace period expired.
            let _ = unsafe { TerminateProcess(guard.0, 1) };
        }
    }
}

/// Executable basename for `pid` via `QueryFullProcessImageNameW`, or `None`.
pub fn process_exe_basename(pid: u32) -> Option<String> {
    // SAFETY: limited handle closed once via ProcessHandle drop.
    let proc_handle = unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid) }
        .ok()
        .map(ProcessHandle)?;
    let mut buf = vec![0u16; 1024];
    let mut len = buf.len() as u32;
    // SAFETY: valid out buffer/len pointers for the query.
    let ok = unsafe {
        QueryFullProcessImageNameW(
            proc_handle.0,
            windows::Win32::System::Threading::PROCESS_NAME_FORMAT(0),
            windows::core::PWSTR(buf.as_mut_ptr()),
            &mut len,
        )
    };
    if ok.is_err() {
        return None;
    }
    let path = String::from_utf16_lossy(&buf[..len as usize]);
    path.rsplit(['\\', '/']).next().map(|s| s.to_string())
}

/// Build a [`Target`] binding `(pid, start_time_100ns, hwnd)` from a live HWND.
pub fn target_from_hwnd(hwnd: usize) -> DiveResult<Target> {
    if hwnd == 0 {
        return Err(DiveError::TargetNotFound("null hwnd".into()));
    }
    let (pid, _uia_hwnd) = resolve_uia_root(hwnd);
    let start_time = process_start_time(pid)
        .ok_or_else(|| DiveError::TargetNotFound(format!("process {pid} unavailable")))?;
    Ok(Target::new(pid, start_time, hwnd))
}

unsafe fn cached_bool(el: &IUIAutomationElement, id: UIA_PROPERTY_ID) -> bool {
    // SAFETY: Cached property query on element from this thread's UIA client.
    unsafe { el.GetCachedPropertyValue(id) }
        .ok()
        .and_then(|v| bool::try_from(&v).ok())
        .unwrap_or(false)
}

fn read_patterns(el: &IUIAutomationElement) -> Vec<String> {
    let mut out = Vec::new();
    // SAFETY: Querying supported control patterns on a live UIA element.
    unsafe {
        if el
            .GetCurrentPatternAs::<IUIAutomationInvokePattern>(UIA_InvokePatternId)
            .is_ok()
        {
            out.push("invoke".into());
        }
        if el
            .GetCurrentPatternAs::<IUIAutomationTogglePattern>(UIA_TogglePatternId)
            .is_ok()
        {
            out.push("toggle".into());
        }
        if el
            .GetCurrentPatternAs::<IUIAutomationSelectionItemPattern>(UIA_SelectionItemPatternId)
            .is_ok()
        {
            out.push("selection_item".into());
        }
        if el
            .GetCurrentPatternAs::<IUIAutomationExpandCollapsePattern>(UIA_ExpandCollapsePatternId)
            .is_ok()
        {
            out.push("expand_collapse".into());
        }
        if el
            .GetCurrentPatternAs::<IUIAutomationValuePattern>(UIA_ValuePatternId)
            .is_ok()
        {
            out.push("value".into());
        }
        if el
            .GetCurrentPatternAs::<IUIAutomationLegacyIAccessiblePattern>(
                UIA_LegacyIAccessiblePatternId,
            )
            .and_then(|p| p.CurrentDefaultAction())
            .is_ok_and(|a| !a.is_empty())
        {
            out.push("default_action".into());
        }
    }
    out
}

struct ComThreadState {
    uia: IUIAutomation,
    cache: IUIAutomationCacheRequest,
}

impl ComThreadState {
    fn new() -> DiveResult<Self> {
        // SAFETY: Called once on the dedicated UIA COM thread (MTA).
        unsafe {
            let hr = CoInitializeEx(None, COINIT_MULTITHREADED);
            if hr.is_err() {
                return Err(DiveError::UiaUnavailable(format!(
                    "CoInitializeEx failed: {hr:?}"
                )));
            }
            let uia: IUIAutomation = CoCreateInstance(&CUIAutomation, None, CLSCTX_INPROC_SERVER)
                .map_err(|e| {
                DiveError::UiaUnavailable(format!("CUIAutomation create failed: {e}"))
            })?;
            let cache = uia
                .CreateCacheRequest()
                .map_err(|e| DiveError::UiaUnavailable(format!("CreateCacheRequest: {e}")))?;
            for id in CACHED_PROPERTIES {
                cache
                    .AddProperty(id)
                    .map_err(|e| DiveError::UiaUnavailable(format!("AddProperty: {e}")))?;
            }
            for id in OPTIONAL_DIALOG_PROPERTIES {
                let _ = cache.AddProperty(id);
            }
            cache
                .SetTreeScope(TreeScope_Subtree)
                .map_err(|e| DiveError::UiaUnavailable(format!("SetTreeScope: {e}")))?;
            let control_view = uia
                .ControlViewCondition()
                .map_err(|e| DiveError::UiaUnavailable(format!("ControlViewCondition: {e}")))?;
            cache
                .SetTreeFilter(&control_view)
                .map_err(|e| DiveError::UiaUnavailable(format!("SetTreeFilter: {e}")))?;
            Ok(Self { uia, cache })
        }
    }

    fn walk_hwnd(&self, uia_hwnd: usize) -> DiveResult<UiaRawNode> {
        let mut visited = 0usize;
        let mut props_budget = MAX_PROMPT_ELEMENTS * 2;
        // SAFETY: ElementFromHandleBuildCache runs on the dedicated COM thread.
        let root = unsafe {
            self.uia
                .ElementFromHandleBuildCache(hwnd_from_usize(uia_hwnd), &self.cache)
        }
        .map_err(|e| DiveError::UiaUnavailable(format!("ElementFromHandleBuildCache: {e}")))?;
        self.read_node(&root, false, 0, &mut visited, &mut props_budget)
    }

    /// Chromium builds its accessibility tree lazily: until the top-level
    /// element receives focus, walks return only browser chrome (and the
    /// renderer HWND yields a 3-node "Chrome Legacy Window" stub). Focusing
    /// the top element activates AX construction; callers re-walk after.
    /// Best-effort: any failure is ignored (the walk simply stays chrome-only
    /// and the caller polls again, fail-closed).
    fn wake_ax_tree(&self, uia_hwnd: usize) {
        if let Ok(el) = unsafe { self.uia.ElementFromHandle(hwnd_from_usize(uia_hwnd)) } {
            let _ = unsafe { el.SetFocus() };
        }
    }

    fn read_node(
        &self,
        el: &IUIAutomationElement,
        under_password: bool,
        depth: usize,
        visited: &mut usize,
        props_budget: &mut usize,
    ) -> DiveResult<UiaRawNode> {
        *visited += 1;
        // SAFETY: Cached property reads on element from this thread's UIA client.
        unsafe {
            let control_type = el.CachedControlType().map(|c| c.0).unwrap_or(0);
            // Fail-closed: unreadable IsPassword is treated as secret.
            let is_password = el.CachedIsPassword().map(|b| b.as_bool()).unwrap_or(true);
            let r = el.CachedBoundingRectangle().unwrap_or_default();
            let rect = Rect::new(
                r.left,
                r.top,
                r.right.saturating_sub(r.left),
                r.bottom.saturating_sub(r.top),
            );
            let secure = is_password || under_password;
            let name = el.CachedName().map(|s| s.to_string()).unwrap_or_default();
            let automation_id = el
                .CachedAutomationId()
                .map(|s| s.to_string())
                .unwrap_or_default();
            let help_text = el
                .CachedHelpText()
                .map(|s| s.to_string())
                .unwrap_or_default();
            let has_bounds = rect.w > 0 && rect.h > 0;
            let has_label = !name.trim().is_empty()
                || !help_text.trim().is_empty()
                || !automation_id.trim().is_empty();
            // Only perform uncached cross-process pattern/value reads for visible,
            // labeled, interactive nodes within the prompt-cap budget. Layout divs
            // and plain text labels otherwise trigger thousands of COM round trips
            // on Chromium pages (causing 2s+ timeouts). Password rects stay uncapped
            // because is_password and screen_rect come strictly from the cache.
            let wants_live_props = !secure
                && has_bounds
                && has_label
                && *props_budget > 0
                && is_promotable_control(control_type)
                && !matches!(control_type, control::TEXT | control::DOCUMENT);
            let (value, patterns) = if wants_live_props {
                *props_budget -= 1;
                let v = if reads_value(control_type, is_password, under_password) {
                    el.GetCurrentPatternAs::<IUIAutomationValuePattern>(UIA_ValuePatternId)
                        .ok()
                        .and_then(|p| p.CurrentValue().ok())
                        .map(|v| clip_value(&v.to_string()))
                } else {
                    None
                };
                (v, read_patterns(el))
            } else {
                (None, Vec::new())
            };
            let mut node = UiaRawNode {
                control_type,
                name,
                automation_id,
                help_text,
                value,
                is_enabled: el.CachedIsEnabled().map(|b| b.as_bool()).unwrap_or(false),
                is_password,
                process_id: el.CachedProcessId().unwrap_or(0) as u32,
                screen_rect: rect,
                class_name: el
                    .CachedClassName()
                    .map(|s| s.to_string())
                    .unwrap_or_default(),
                is_dialog: cached_bool(el, UIA_IsDialogPropertyId),
                is_modal: cached_bool(el, UIA_WindowIsModalPropertyId),
                patterns,
                children: Vec::new(),
            };
            if depth < MAX_UIA_DEPTH && *visited < MAX_UIA_NODES {
                if let Ok(children) = el.GetCachedChildren() {
                    let count = children.Length().unwrap_or(0);
                    for i in 0..count {
                        if *visited >= MAX_UIA_NODES {
                            break;
                        }
                        if let Ok(child) = children.GetElement(i) {
                            node.children.push(self.read_node(
                                &child,
                                secure,
                                depth + 1,
                                visited,
                                props_budget,
                            )?);
                        }
                    }
                }
            }
            Ok(node)
        }
    }
}

impl Drop for ComThreadState {
    fn drop(&mut self) {
        // SAFETY: Pairs with CoInitializeEx on the same thread after COM refs drop?
        // Field drop order drops `uia` and `cache` before or after `Drop::drop`;
        // to ensure COM interfaces release before CoUninitialize, we use a wrapper
        // in `walk_hwnd_on_fresh_thread`. Here we leave `CoUninitialize` in the thread fn.
    }
}

/// Walk `target` on a dedicated COM thread bounded by `timeout`.
/// If the target exited, belongs to MAOS, fails COM/UIA, or times out,
/// returns an error so the caller holds the frame instead of sending unredacted pixels.
pub fn walk_target_raw(
    target: Target,
    excluded_pids: &[u32],
    timeout: Duration,
) -> DiveResult<Vec<UiaRawNode>> {
    if is_excluded_pid(target.pid, excluded_pids) {
        return Err(DiveError::MaosWindowExcluded);
    }
    let (uia_pid, uia_hwnd) = resolve_uia_root(target.hwnd);
    if is_excluded_pid(uia_pid, excluded_pids) {
        return Err(DiveError::MaosWindowExcluded);
    }
    if process_start_time(target.pid) != Some(target.start_time_100ns) {
        return Err(DiveError::UiaUnavailable("target process exited".into()));
    }

    let (tx, rx) = mpsc::channel();
    thread::Builder::new()
        .name("maos-dive-uia".into())
        .spawn(move || {
            let res = (|| {
                let state = ComThreadState::new()?;
                let renderers = find_renderer_hwnds(uia_hwnd);
                let root = state.walk_hwnd(uia_hwnd)?;
                fn has_document(n: &UiaRawNode) -> bool {
                    n.control_type == control::DOCUMENT
                        || n.children.iter().any(has_document)
                }
                let root_has_doc = has_document(&root);
                let mut roots = vec![root];
                // Chromium/Electron: only walk renderer HWND subtree(s) when the
                // top-level walk did not already include a Document tree (avoids
                // duplicating up to 3000 nodes + cross-process COM calls on heavy tabs).
                if !root_has_doc {
                    for child in &renderers {
                        if *child != uia_hwnd {
                            if let Ok(renderer_root) = state.walk_hwnd(*child) {
                                roots.push(renderer_root);
                            }
                        }
                    }
                }
                // Chromium AX wake: only on Chromium/Electron windows (those with
                // a RenderWidgetHostHWND) when no walked tree contains a Document.
                // Native apps (e.g. Windows Terminal) never pay SetFocus + 300ms sleep.
                if !renderers.is_empty() && !roots.iter().any(has_document) {
                    state.wake_ax_tree(uia_hwnd);
                    std::thread::sleep(Duration::from_millis(300));
                    if let Ok(r2) = state.walk_hwnd(uia_hwnd) {
                        roots.push(r2);
                    }
                    for child in &renderers {
                        if *child != uia_hwnd {
                            if let Ok(rr) = state.walk_hwnd(*child) {
                                roots.push(rr);
                            }
                        }
                    }
                }
                drop(state);
                // SAFETY: All COM interfaces on this thread have been dropped.
                unsafe {
                    CoUninitialize();
                }
                Ok(roots)
            })();
            let _ = tx.send(res);
        })
        .map_err(|e| DiveError::UiaUnavailable(format!("failed to spawn UIA thread: {e}")))?;

    match rx.recv_timeout(timeout) {
        Ok(res) => res,
        Err(mpsc::RecvTimeoutError::Timeout) => Err(DiveError::UiaUnavailable(format!(
            "UIA walk timed out after {} ms; frame held",
            timeout.as_millis()
        ))),
        Err(mpsc::RecvTimeoutError::Disconnected) => Err(DiveError::UiaUnavailable(
            "UIA worker thread disconnected".into(),
        )),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn dummy_target() -> Target {
        Target::new(1234, 9999, 0x100)
    }

    #[test]
    fn password_field_drops_value_and_collects_rect_even_past_300_cap() {
        let mut children = Vec::new();
        for i in 0..320 {
            children.push(UiaRawNode {
                control_type: control::BUTTON,
                name: format!("Btn {i}"),
                is_enabled: true,
                is_password: false,
                process_id: 1234,
                screen_rect: Rect::new(10, 10, 60, 24),
                ..Default::default()
            });
        }
        // Password element placed AFTER the 300-row prompt cap!
        children.push(UiaRawNode {
            control_type: control::EDIT,
            name: "Secret".into(),
            value: Some("SHOULD_NEVER_LEAK".into()),
            is_enabled: true,
            is_password: true,
            process_id: 1234,
            screen_rect: Rect::new(50, 80, 200, 30),
            ..Default::default()
        });
        let root = UiaRawNode {
            control_type: control::WINDOW,
            name: "Root".into(),
            is_enabled: true,
            is_password: false,
            process_id: 1234,
            screen_rect: Rect::new(0, 0, 640, 380),
            children,
            ..Default::default()
        };

        let snap = normalize_uia_tree(&[root], dummy_target(), &[], 0, 0, 640, 380, 616, 364)
            .expect("normalize succeeds");
        assert!(snap.elements.len() <= MAX_PROMPT_ELEMENTS);
        assert!(snap.truncated);
        assert_eq!(snap.password_rects.len(), 1);
        assert_eq!(snap.password_rects[0], Rect::new(50, 80, 200, 30));
        assert!(snap
            .elements
            .iter()
            .all(|e| e.value_preview.as_deref() != Some("SHOULD_NEVER_LEAK")));
    }

    #[test]
    fn password_container_collects_child_rects_in_password_rects() {
        let child = UiaRawNode {
            control_type: control::TEXT,
            name: "Hidden child".into(),
            value: Some("CHILD_SECRET".into()),
            is_enabled: true,
            is_password: false,
            process_id: 1234,
            screen_rect: Rect::new(60, 90, 120, 20),
            ..Default::default()
        };
        let container = UiaRawNode {
            control_type: control::EDIT,
            name: "PasswordBox".into(),
            is_enabled: true,
            is_password: true,
            process_id: 1234,
            screen_rect: Rect::new(50, 80, 200, 40),
            children: vec![child],
            ..Default::default()
        };
        let root = UiaRawNode {
            control_type: control::WINDOW,
            name: "Root".into(),
            is_enabled: true,
            is_password: false,
            process_id: 1234,
            screen_rect: Rect::new(0, 0, 640, 380),
            children: vec![container],
            ..Default::default()
        };
        let snap = normalize_uia_tree(&[root], dummy_target(), &[], 0, 0, 640, 380, 616, 364)
            .expect("normalize succeeds");
        assert!(snap.password_rects.contains(&Rect::new(50, 80, 200, 40)));
        assert!(snap.password_rects.contains(&Rect::new(60, 90, 120, 20)));
        assert!(snap.elements.iter().all(|e| e.is_password && e.value_preview.is_none()));
    }

    #[test]
    fn maos_owned_pid_is_excluded() {
        let self_pid = std::process::id();
        let target = Target::new(self_pid, 1, 0x200);
        let err = normalize_uia_tree(&[], target, &[], 0, 0, 640, 380, 616, 364)
            .expect_err("self PID must be excluded");
        assert_eq!(err, DiveError::MaosWindowExcluded);

        let target2 = Target::new(4242, 1, 0x200);
        let err2 = normalize_uia_tree(&[], target2, &[4242], 0, 0, 640, 380, 616, 364)
            .expect_err("excluded PID must be rejected");
        assert_eq!(err2, DiveError::MaosWindowExcluded);
    }

    #[test]
    fn frame_to_physical_round_trips_inside_element_rect() {
        let phys_left = 100;
        let phys_top = 80;
        let phys_w = 640u32;
        let phys_h = 380u32;
        let frame_w = 616u32;
        let frame_h = 364u32;
        for i in 0..20 {
            let sr = Rect::new(120 + (i % 5) * 100, 100 + (i / 5) * 60, 80, 32);
            let fr =
                map_screen_rect_to_frame(sr, phys_left, phys_top, phys_w, phys_h, frame_w, frame_h);
            let (fcx, fcy) = fr.center();
            let px = phys_left + ((fcx as i64 * phys_w as i64) / frame_w as i64) as i32;
            let py = phys_top + ((fcy as i64 * phys_h as i64) / frame_h as i64) as i32;
            assert!(sr.contains(px, py), "target {i}: ({px},{py}) not in {sr:?}");
        }
    }

    #[test]
    fn zero_timeout_or_invalid_target_holds_frame_with_uia_unavailable() {
        // Non-existent PID/start_time must fail closed with UiaUnavailable.
        let fake = Target::new(999_999, 1, 0x1234);
        let err = walk_target_raw(fake, &[], Duration::from_millis(50))
            .expect_err("invalid target must return error");
        assert!(matches!(err, DiveError::UiaUnavailable(_)));
    }

    #[test]
    fn overlay_and_tool_window_styles_are_excluded() {
        assert!(!is_excluded_window_style(0x0020_0100)); // normal window (Chrome / Terminal)
        assert!(!is_excluded_window_style(0x0000_0110)); // Notepad
        assert!(is_excluded_window_style(0x0828_00A8)); // Wispr Flow Status overlay
        assert!(is_excluded_window_style(0x0808_0080)); // NVIDIA GeForce Overlay
        assert!(is_excluded_window_style(WS_EX_TOOLWINDOW.0));
        assert!(is_excluded_window_style(WS_EX_NOACTIVATE.0));
    }
}
