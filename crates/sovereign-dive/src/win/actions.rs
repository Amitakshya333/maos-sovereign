// Copyright (c) 2026 Freefall contributors
// Copyright (c) 2024 Andrew Ng
// Licensed under the MIT License (https://opensource.org/licenses/MIT).
// ported from walidboulanouar/freefall@67d375713405aab12cea4bc5eadab121d822af71:clients/windows/src/win/ax.rs
// ported from walidboulanouar/freefall@67d375713405aab12cea4bc5eadab121d822af71:clients/windows/src/uia.rs
// ported from andrewyng/openworker@5cc16c23c8dd9f196f26d341b825fac956fc9e7a:harness/examples/computer-tools/src/lib.rs

//! Dedicated UIA COM thread (CONTRACTS A3), Background/Drive action dispatch,
//! single-use `ObsId` consumption (including in `Mode::DryRun`), and loop-verb
//! rejection (`DiveError::InvalidCommand`).

use std::collections::HashMap;
use std::ffi::c_void;
use std::path::{Path, PathBuf};
use std::sync::mpsc::{channel, Sender};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use windows::core::BSTR;
use windows::Win32::Foundation::{CloseHandle, FILETIME, HANDLE, HWND, RECT, WAIT_TIMEOUT};
use windows::Win32::System::Com::{
    CoCreateInstance, CoInitializeEx, CoUninitialize, CLSCTX_INPROC_SERVER,
    COINIT_MULTITHREADED,
};
use windows::Win32::System::Threading::{
    GetProcessTimes, OpenProcess, WaitForSingleObject, PROCESS_QUERY_LIMITED_INFORMATION,
    PROCESS_SYNCHRONIZE,
};
use windows::Win32::UI::Accessibility::{
    CUIAutomation, IUIAutomation, IUIAutomationCacheRequest, IUIAutomationElement,
    IUIAutomationExpandCollapsePattern,
    IUIAutomationInvokePattern, IUIAutomationLegacyIAccessiblePattern, IUIAutomationScrollPattern,
    IUIAutomationSelectionItemPattern, IUIAutomationTogglePattern, IUIAutomationValuePattern,
    ScrollAmount_LargeDecrement, ScrollAmount_LargeIncrement, ScrollAmount_NoAmount,
    TreeScope_Subtree, UIA_ButtonControlTypeId, UIA_CheckBoxControlTypeId,
    UIA_ComboBoxControlTypeId, UIA_ControlTypePropertyId, UIA_DataItemControlTypeId,
    UIA_DocumentControlTypeId, UIA_EditControlTypeId, UIA_ExpandCollapsePatternId,
    UIA_HyperlinkControlTypeId, UIA_ImageControlTypeId, UIA_InvokePatternId,
    UIA_IsEnabledPropertyId, UIA_IsPasswordPropertyId, UIA_LegacyIAccessiblePatternId,
    UIA_ListItemControlTypeId, UIA_MenuItemControlTypeId, UIA_NamePropertyId,
    UIA_ProcessIdPropertyId, UIA_RadioButtonControlTypeId, UIA_ScrollPatternId,
    UIA_SelectionItemPatternId, UIA_SliderControlTypeId, UIA_SpinnerControlTypeId,
    UIA_SplitButtonControlTypeId, UIA_TabItemControlTypeId, UIA_TextControlTypeId,
    UIA_TogglePatternId, UIA_TreeItemControlTypeId, UIA_ValuePatternId,
    UIA_WindowControlTypeId, UIA_BoundingRectanglePropertyId,
};
use windows::Win32::UI::WindowsAndMessaging::{
    GetWindowThreadProcessId, ShowWindow, SW_SHOWNORMAL,
};

use super::hooks::HookMonitor;
use super::input::WinInput;
use crate::command::{Command, OpenTarget, ScrollDir, ScrollTarget};
use crate::desktop::{DiveError, DiveResult};
use crate::types::{ActOutcome, AxElement, Mode, ObsId, Observation, Rect, Target};

const MAX_OBS_AGE: Duration = Duration::from_secs(30);
const MAX_UIA_NODES: usize = 3000;
const MAX_UIA_DEPTH: usize = 40;
const RECT_TOLERANCE_PX: i32 = 1;

/// UIA control patterns probed on a live element at act time.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Patterns {
    pub invoke: bool,
    pub toggle: bool,
    pub selection_item: bool,
    pub expand_collapse: bool,
    pub value: bool,
    pub default_action: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum UiaAct {
    Invoke,
    Toggle,
    Select,
    Expand,
    DefaultAction,
    Focus,
    SetValue(String),
}

impl UiaAct {
    pub fn via(&self) -> &'static str {
        match self {
            UiaAct::Invoke => "uia_invoke",
            UiaAct::Toggle => "uia_toggle",
            UiaAct::Select => "uia_select",
            UiaAct::Expand => "uia_expand",
            UiaAct::DefaultAction => "uia_default_action",
            UiaAct::Focus => "uia_focus",
            UiaAct::SetValue(_) => "uia_set_value",
        }
    }
}

/// Choose the UIA pattern for `press #N` or `focus #N` following CONTRACTS precedence:
/// `Invoke -> Toggle -> SelectionItem -> ExpandCollapse -> LegacyIAccessible.DoDefaultAction`.
/// Refuses password fields unconditionally and refuses focus-stealing actions in Background.
pub fn plan_press_or_focus(
    role: &str,
    is_password: bool,
    patterns: Patterns,
    background: bool,
) -> Result<UiaAct, (String, String)> {
    if is_password {
        return Err((
            "password_field".to_owned(),
            "secure password fields are never read or actuated by element".to_owned(),
        ));
    }
    let is_field = matches!(role, "field" | "combobox" | "document");
    if background && is_field {
        return Err((
            "background_focus".to_owned(),
            "focusing a field in Background mode would steal foreground focus; use Drive mode"
                .to_owned(),
        ));
    }
    if patterns.invoke {
        Ok(UiaAct::Invoke)
    } else if patterns.toggle {
        Ok(UiaAct::Toggle)
    } else if patterns.selection_item {
        Ok(UiaAct::Select)
    } else if patterns.expand_collapse {
        Ok(UiaAct::Expand)
    } else if is_field {
        Ok(UiaAct::Focus)
    } else if patterns.default_action {
        Ok(UiaAct::DefaultAction)
    } else {
        Err((
            "no_press_action".to_owned(),
            format!("element role '{role}' exposes no supported press pattern"),
        ))
    }
}

/// CONTRACTS A2: reject loop-control verbs passed directly to `Desktop::act`.
pub fn validate_os_verb(cmd: &Command) -> DiveResult<()> {
    if cmd.is_os_verb() {
        Ok(())
    } else {
        Err(DiveError::InvalidCommand(format!(
            "loop-control verb '{}' must not be passed to Desktop::act",
            cmd.verb_name()
        )))
    }
}

/// Produce a descriptive [`ActOutcome::DryRun`] without touching the OS.
pub fn execute_dry_run(obs: &Observation, cmd: &Command) -> ActOutcome {
    let description = match cmd {
        Command::Press { target_el } => match obs.element(*target_el) {
            Some(el) => format!("would press #{} ({} \"{}\")", el.id, el.role, el.name),
            None => format!("would press #{target_el}"),
        },
        Command::TypeEl { target_el, text } => {
            format!("would type {} bytes into #{target_el}", text.len())
        }
        Command::Focus { target_el } => format!("would focus #{target_el}"),
        Command::Click {
            x,
            y,
            button,
            double,
        } => format!(
            "would {}click ({x}, {y}) {:?}",
            if *double { "double-" } else { "" },
            button
        ),
        Command::TypeText { text } => format!("would type {} bytes into focused field", text.len()),
        Command::Key { keys } => format!("would press key chord {}", keys.join("+")),
        Command::Scroll {
            target,
            direction,
            amount,
        } => format!("would scroll {target:?} {direction:?} by {amount}"),
        Command::Open { target } => format!("would open {target:?}"),
        other => format!("would run {}", other.verb_name()),
    };
    ActOutcome::DryRun { description }
}

/// Consume a single-use `ObsId` from a caller-owned store map before any OS side effect.
pub fn consume_obs_id_from(
    store: &mut HashMap<ObsId, StoredObs>,
    id: &ObsId,
    max_age: Duration,
) -> DiveResult<StoredObs> {
    let Some(stored) = store.remove(id) else {
        return Err(DiveError::StaleObservation(format!(
            "observation '{}' unknown or already consumed",
            id.as_str()
        )));
    };
    if stored.registered_at.elapsed() > max_age {
        return Err(DiveError::StaleObservation(format!(
            "observation '{}' exceeded max age {:?}",
            id.as_str(),
            max_age
        )));
    }
    Ok(stored)
}

#[derive(Debug, Clone)]
pub struct StoredObs {
    pub obs: Observation,
    pub registered_at: Instant,
}

fn role_from_control_type(ct: i32) -> &'static str {
    if ct == UIA_ButtonControlTypeId.0 || ct == UIA_SplitButtonControlTypeId.0 {
        "button"
    } else if ct == UIA_EditControlTypeId.0 {
        "field"
    } else if ct == UIA_DocumentControlTypeId.0 {
        "document"
    } else if ct == UIA_HyperlinkControlTypeId.0 {
        "link"
    } else if ct == UIA_TabItemControlTypeId.0 {
        "tab"
    } else if ct == UIA_MenuItemControlTypeId.0 {
        "menuitem"
    } else if ct == UIA_DataItemControlTypeId.0 {
        "cell"
    } else if ct == UIA_ListItemControlTypeId.0 || ct == UIA_TreeItemControlTypeId.0 {
        "row"
    } else if ct == UIA_CheckBoxControlTypeId.0 {
        "checkbox"
    } else if ct == UIA_RadioButtonControlTypeId.0 {
        "radio"
    } else if ct == UIA_ComboBoxControlTypeId.0 {
        "combobox"
    } else if ct == UIA_SliderControlTypeId.0 || ct == UIA_SpinnerControlTypeId.0 {
        "slider"
    } else if ct == UIA_TextControlTypeId.0 {
        "text"
    } else if ct == UIA_ImageControlTypeId.0 {
        "image"
    } else if ct == UIA_WindowControlTypeId.0 {
        "window"
    } else {
        "group"
    }
}

fn filetime_u64(ft: FILETIME) -> u64 {
    ((ft.dwHighDateTime as u64) << 32) | (ft.dwLowDateTime as u64)
}

/// Process creation FILETIME ticks (0 / None if exited or inaccessible).
pub fn process_start_time(pid: u32) -> Option<u64> {
    if pid == 0 {
        return None;
    }
    // SAFETY: Handle is closed before returning.
    unsafe {
        let h: HANDLE = OpenProcess(
            PROCESS_QUERY_LIMITED_INFORMATION | PROCESS_SYNCHRONIZE,
            false,
            pid,
        )
        .ok()?;
        let alive = WaitForSingleObject(h, 0) == WAIT_TIMEOUT;
        let mut created = FILETIME::default();
        let mut exited = FILETIME::default();
        let mut kernel = FILETIME::default();
        let mut user = FILETIME::default();
        let ok = alive
            && GetProcessTimes(h, &mut created, &mut exited, &mut kernel, &mut user).is_ok();
        let _ = CloseHandle(h);
        if ok {
            let t = filetime_u64(created);
            (t != 0).then_some(t)
        } else {
            None
        }
    }
}

fn verify_target_alive(target: Target) -> DiveResult<()> {
    let mut pid = 0u32;
    // SAFETY: Pure Win32 query on target HWND.
    unsafe {
        GetWindowThreadProcessId(HWND(target.hwnd as *mut c_void), Some(&mut pid));
    }
    let (resolved_pid, _) = crate::win::uia::resolve_uia_root(target.hwnd);
    if pid == 0 || (pid != target.pid && resolved_pid != target.pid) {
        return Err(DiveError::TargetNotFound(format!(
            "hwnd 0x{:x} no longer owned by pid {}",
            target.hwnd, target.pid
        )));
    }
    let started = process_start_time(target.pid)
        .ok_or_else(|| DiveError::TargetNotFound(format!("pid {} exited", target.pid)))?;
    if target.start_time_100ns != 0 && started != target.start_time_100ns {
        return Err(DiveError::TargetNotFound(format!(
            "pid {} start time changed (expected {}, got {started})",
            target.pid, target.start_time_100ns
        )));
    }
    Ok(())
}

fn rect_close(a: Rect, b: Rect) -> bool {
    (a.x - b.x).abs() <= RECT_TOLERANCE_PX
        && (a.y - b.y).abs() <= RECT_TOLERANCE_PX
        && (a.w - b.w).abs() <= RECT_TOLERANCE_PX
        && (a.h - b.h).abs() <= RECT_TOLERANCE_PX
}

fn physical_to_frame(obs: &Observation, r: RECT) -> Rect {
    let left = r.left - obs.physical_left;
    let top = r.top - obs.physical_top;
    let width = r.right - r.left;
    let height = r.bottom - r.top;
    if obs.physical_width == 0 || obs.physical_height == 0 {
        return Rect::new(left, top, width, height);
    }
    let sx = obs.frame_width as f64 / obs.physical_width as f64;
    let sy = obs.frame_height as f64 / obs.physical_height as f64;
    Rect::new(
        (left as f64 * sx).round() as i32,
        (top as f64 * sy).round() as i32,
        (width as f64 * sx).round() as i32,
        (height as f64 * sy).round() as i32,
    )
}

unsafe fn query_patterns(el: &IUIAutomationElement) -> Patterns {
    // SAFETY: Pattern queries on a live element owned by the UIA COM thread.
    unsafe {
        Patterns {
            invoke: el
                .GetCurrentPatternAs::<IUIAutomationInvokePattern>(UIA_InvokePatternId)
                .is_ok(),
            toggle: el
                .GetCurrentPatternAs::<IUIAutomationTogglePattern>(UIA_TogglePatternId)
                .is_ok(),
            selection_item: el
                .GetCurrentPatternAs::<IUIAutomationSelectionItemPattern>(UIA_SelectionItemPatternId)
                .is_ok(),
            expand_collapse: el
                .GetCurrentPatternAs::<IUIAutomationExpandCollapsePattern>(
                    UIA_ExpandCollapsePatternId,
                )
                .is_ok(),
            value: el
                .GetCurrentPatternAs::<IUIAutomationValuePattern>(UIA_ValuePatternId)
                .is_ok(),
            default_action: el
                .GetCurrentPatternAs::<IUIAutomationLegacyIAccessiblePattern>(
                    UIA_LegacyIAccessiblePatternId,
                )
                .and_then(|p| p.CurrentDefaultAction())
                .is_ok_and(|a| !a.is_empty()),
        }
    }
}

unsafe fn build_subtree_root_and_cache(
    uia: &IUIAutomation,
    target: Target,
) -> DiveResult<(IUIAutomationCacheRequest, IUIAutomationElement)> {
    // SAFETY: Invoked exclusively on the dedicated UIA COM thread.
    unsafe {
        let cache = uia
            .CreateCacheRequest()
            .map_err(|e| DiveError::UiaUnavailable(format!("CreateCacheRequest: {e}")))?;
        for prop in [
            UIA_BoundingRectanglePropertyId,
            UIA_ProcessIdPropertyId,
            UIA_ControlTypePropertyId,
            UIA_NamePropertyId,
            UIA_IsEnabledPropertyId,
            UIA_IsPasswordPropertyId,
        ] {
            cache
                .AddProperty(prop)
                .map_err(|e| DiveError::UiaUnavailable(format!("AddProperty: {e}")))?;
        }
        cache
            .SetTreeScope(TreeScope_Subtree)
            .map_err(|e| DiveError::UiaUnavailable(format!("SetTreeScope: {e}")))?;
        let cond = uia
            .ControlViewCondition()
            .map_err(|e| DiveError::UiaUnavailable(format!("ControlViewCondition: {e}")))?;
        cache
            .SetTreeFilter(&cond)
            .map_err(|e| DiveError::UiaUnavailable(format!("SetTreeFilter: {e}")))?;

        let (_, uia_hwnd) = crate::win::uia::resolve_uia_root(target.hwnd);
        let root = uia
            .ElementFromHandleBuildCache(HWND(uia_hwnd as *mut c_void), &cache)
            .map_err(|e| DiveError::UiaUnavailable(format!("ElementFromHandleBuildCache: {e}")))?;
        Ok((cache, root))
    }
}

unsafe fn read_live_subtree_elements(
    uia: &IUIAutomation,
    target: Target,
) -> DiveResult<Vec<(AxElement, IUIAutomationElement)>> {
    // SAFETY: Invoked exclusively on the dedicated UIA COM thread.
    unsafe {
        let (_cache, root) = build_subtree_root_and_cache(uia, target)?;
        let mut out = Vec::new();
        let mut visited = 0usize;
        collect_cached(&root, target.pid, false, 0, &mut visited, &mut out);
        Ok(out)
    }
}

unsafe fn find_live_element_early(
    uia: &IUIAutomation,
    obs: &Observation,
    expected: &AxElement,
) -> DiveResult<Option<(AxElement, IUIAutomationElement)>> {
    // SAFETY: Invoked exclusively on the dedicated UIA COM thread.
    unsafe {
        let (_cache, root) = build_subtree_root_and_cache(uia, obs.target)?;
        let mut visited = 0usize;
        Ok(collect_cached_until(
            &root,
            obs,
            expected,
            obs.target.pid,
            false,
            0,
            &mut visited,
        ))
    }
}

unsafe fn collect_cached_until(
    el: &IUIAutomationElement,
    obs: &Observation,
    expected: &AxElement,
    target_pid: u32,
    under_password: bool,
    depth: usize,
    visited: &mut usize,
) -> Option<(AxElement, IUIAutomationElement)> {
    if depth > MAX_UIA_DEPTH || *visited >= MAX_UIA_NODES {
        return None;
    }
    *visited += 1;
    // SAFETY: Cached reads on element created by this thread's UIA client.
    unsafe {
        let el_pid = el.CachedProcessId().unwrap_or(0) as u32;
        if el_pid != 0 && el_pid != target_pid {
            return None;
        }
        let ct = el.CachedControlType().map(|c| c.0).unwrap_or(0);
        // Fail closed: unreadable IsPassword is treated as secret.
        let is_password = el.CachedIsPassword().map(|b| b.as_bool()).unwrap_or(true);
        let role = role_from_control_type(ct).to_owned();
        let name = el.CachedName().map(|s| s.to_string()).unwrap_or_default();
        let enabled = el.CachedIsEnabled().map(|b| b.as_bool()).unwrap_or(false);
        let r = el.CachedBoundingRectangle().unwrap_or_default();
        let rect = Rect::new(r.left, r.top, r.right - r.left, r.bottom - r.top);
        let effective_password = is_password || under_password;
        let mapped = physical_to_frame(obs, r);
        if role == expected.role && name == expected.name && rect_close(mapped, expected.rect) {
            return Some((
                AxElement {
                    id: expected.id,
                    role,
                    name,
                    value_preview: None,
                    is_password: effective_password,
                    enabled,
                    rect,
                    in_dialog: false,
                    patterns: Vec::new(),
                },
                el.clone(),
            ));
        }
        if effective_password {
            // Never walk children beneath a password field.
            return None;
        }
        if let Ok(children) = el.GetCachedChildren() {
            let n = children.Length().unwrap_or(0);
            for i in 0..n {
                if *visited >= MAX_UIA_NODES {
                    break;
                }
                if let Ok(child) = children.GetElement(i) {
                    if let Some(found) = collect_cached_until(
                        &child,
                        obs,
                        expected,
                        target_pid,
                        false,
                        depth + 1,
                        visited,
                    ) {
                        return Some(found);
                    }
                }
            }
        }
        None
    }
}

unsafe fn collect_cached(
    el: &IUIAutomationElement,
    target_pid: u32,
    under_password: bool,
    depth: usize,
    visited: &mut usize,
    out: &mut Vec<(AxElement, IUIAutomationElement)>,
) {
    if depth > MAX_UIA_DEPTH || *visited >= MAX_UIA_NODES {
        return;
    }
    *visited += 1;
    // SAFETY: Cached reads on element created by this thread's UIA client.
    unsafe {
        let el_pid = el.CachedProcessId().unwrap_or(0) as u32;
        if el_pid != 0 && el_pid != target_pid {
            return;
        }
        let ct = el.CachedControlType().map(|c| c.0).unwrap_or(0);
        // Fail closed: unreadable IsPassword is treated as secret.
        let is_password = el.CachedIsPassword().map(|b| b.as_bool()).unwrap_or(true);
        let role = role_from_control_type(ct).to_owned();
        let name = el.CachedName().map(|s| s.to_string()).unwrap_or_default();
        let enabled = el.CachedIsEnabled().map(|b| b.as_bool()).unwrap_or(false);
        let r = el.CachedBoundingRectangle().unwrap_or_default();
        let rect = Rect::new(r.left, r.top, r.right - r.left, r.bottom - r.top);
        let id = (out.len() + 1) as u32;
        out.push((
            AxElement {
                id,
                role,
                name,
                value_preview: None,
                is_password: is_password || under_password,
                enabled,
                rect,
                in_dialog: false,
                patterns: Vec::new(),
            },
            el.clone(),
        ));
        if is_password || under_password {
            // Never walk children beneath a password field.
            return;
        }
        if let Ok(children) = el.GetCachedChildren() {
            let n = children.Length().unwrap_or(0);
            for i in 0..n {
                if *visited >= MAX_UIA_NODES {
                    break;
                }
                if let Ok(child) = children.GetElement(i) {
                    collect_cached(&child, target_pid, false, depth + 1, visited, out);
                }
            }
        }
    }
}

enum UiaReq {
    Press {
        obs: Observation,
        element: AxElement,
        background: bool,
        reply: Sender<ActOutcome>,
    },
    TypeEl {
        obs: Observation,
        element: AxElement,
        text: String,
        background: bool,
        reply: Sender<Result<ActOutcome, ()>>,
    },
    Focus {
        obs: Observation,
        element: AxElement,
        background: bool,
        reply: Sender<ActOutcome>,
    },
    ScrollEl {
        obs: Observation,
        element: AxElement,
        direction: ScrollDir,
        amount: u32,
        reply: Sender<ActOutcome>,
    },
    ReadValue {
        target: Target,
        name: String,
        reply: Sender<Option<String>>,
    },
    Snapshot {
        target: Target,
        reply: Sender<DiveResult<Vec<AxElement>>>,
    },
    Shutdown,
}

fn exec_uia_press(
    uia: &IUIAutomation,
    obs: &Observation,
    expected: &AxElement,
    background: bool,
) -> ActOutcome {
    if expected.is_password {
        return ActOutcome::Refused {
            code: "password_field".to_owned(),
            reason: "secure password fields are never pressed".to_owned(),
        };
    }
    let (meta, el) = match unsafe { find_live_element_early(uia, obs, expected) } {
        Ok(Some(v)) => v,
        Ok(None) => {
            return ActOutcome::StaleTarget {
                reason: format!(
                    "element #{} ({} \"{}\") moved or disappeared",
                    expected.id, expected.role, expected.name
                ),
            };
        }
        Err(e) => {
            return ActOutcome::Refused {
                code: "uia_unavailable".to_owned(),
                reason: e.to_string(),
            };
        }
    };
    if meta.is_password {
        return ActOutcome::Refused {
            code: "password_field".to_owned(),
            reason: "secure password fields are never pressed".to_owned(),
        };
    }
    if !meta.enabled {
        return ActOutcome::Refused {
            code: "element_disabled".to_owned(),
            reason: format!("element #{} is disabled", expected.id),
        };
    }
    let patterns = unsafe { query_patterns(&el) };
    let planned = match plan_press_or_focus(&meta.role, meta.is_password, patterns, background) {
        Ok(p) => p,
        Err((code, reason)) => return ActOutcome::Refused { code, reason },
    };
    let via = planned.via();
    // SAFETY: Pattern invocation on live element belonging to verified target.
    let res = unsafe {
        match planned {
            UiaAct::Invoke => el
                .GetCurrentPatternAs::<IUIAutomationInvokePattern>(UIA_InvokePatternId)
                .and_then(|p| p.Invoke()),
            UiaAct::Toggle => el
                .GetCurrentPatternAs::<IUIAutomationTogglePattern>(UIA_TogglePatternId)
                .and_then(|p| p.Toggle()),
            UiaAct::Select => el
                .GetCurrentPatternAs::<IUIAutomationSelectionItemPattern>(UIA_SelectionItemPatternId)
                .and_then(|p| p.Select()),
            UiaAct::Expand => el
                .GetCurrentPatternAs::<IUIAutomationExpandCollapsePattern>(
                    UIA_ExpandCollapsePatternId,
                )
                .and_then(|p| p.Expand()),
            UiaAct::DefaultAction => el
                .GetCurrentPatternAs::<IUIAutomationLegacyIAccessiblePattern>(
                    UIA_LegacyIAccessiblePatternId,
                )
                .and_then(|p| p.DoDefaultAction()),
            UiaAct::Focus => el.SetFocus(),
            UiaAct::SetValue(val) => el
                .GetCurrentPatternAs::<IUIAutomationValuePattern>(UIA_ValuePatternId)
                .and_then(|p| p.SetValue(&BSTR::from(val.as_str()))),
        }
    };
    match res {
        Ok(()) => ActOutcome::Applied {
            via: via.to_owned(),
            verified: false,
        },
        Err(e) => ActOutcome::Refused {
            code: "uia_action_failed".to_owned(),
            reason: format!("{via} failed: {e}"),
        },
    }
}

fn exec_uia_type_el(
    uia: &IUIAutomation,
    obs: &Observation,
    expected: &AxElement,
    text: &str,
    background: bool,
) -> Result<ActOutcome, ()> {
    if expected.is_password {
        return Ok(ActOutcome::Refused {
            code: "password_field".to_owned(),
            reason: "secure password fields are never typed into by element".to_owned(),
        });
    }
    let (meta, el) = match unsafe { find_live_element_early(uia, obs, expected) } {
        Ok(Some(v)) => v,
        Ok(None) => {
            return Ok(ActOutcome::StaleTarget {
                reason: format!(
                    "element #{} ({} \"{}\") moved or disappeared",
                    expected.id, expected.role, expected.name
                ),
            });
        }
        Err(e) => {
            return Ok(ActOutcome::Refused {
                code: "uia_unavailable".to_owned(),
                reason: e.to_string(),
            });
        }
    };
    if meta.is_password {
        return Ok(ActOutcome::Refused {
            code: "password_field".to_owned(),
            reason: "secure password fields are never typed into by element".to_owned(),
        });
    }
    if !meta.enabled {
        return Ok(ActOutcome::Refused {
            code: "element_disabled".to_owned(),
            reason: format!("element #{} is disabled", expected.id),
        });
    }

    if !background {
        // Drive mode: focus element via UIA, then let WinInput type 15 ms/char.
        // SAFETY: Valid non-password element in verified target window.
        let res = unsafe { el.SetFocus() };
        if let Err(e) = res {
            return Ok(ActOutcome::Refused {
                code: "focus_failed".to_owned(),
                reason: format!("SetFocus failed: {e}"),
            });
        }
        return Err(());
    }

    // Background mode: ValuePattern.SetValue (never steals focus).
    // SAFETY: Non-password element checked above.
    unsafe {
        let Ok(pattern) = el.GetCurrentPatternAs::<IUIAutomationValuePattern>(UIA_ValuePatternId)
        else {
            return Ok(ActOutcome::Refused {
                code: "no_value_pattern".to_owned(),
                reason: format!("element #{} does not support ValuePattern", expected.id),
            });
        };
        if pattern
            .CurrentIsReadOnly()
            .map(|b| b.as_bool())
            .unwrap_or(true)
        {
            return Ok(ActOutcome::Refused {
                code: "field_read_only".to_owned(),
                reason: format!("element #{} is read-only", expected.id),
            });
        }
        let current = pattern
            .CurrentValue()
            .map(|v| v.to_string())
            .unwrap_or_default();
        let combined = format!("{current}{text}");
        match pattern.SetValue(&BSTR::from(combined.as_str())) {
            Ok(()) => Ok(ActOutcome::Applied {
                via: "uia_set_value".to_owned(),
                verified: false,
            }),
            Err(e) => Ok(ActOutcome::Refused {
                code: "uia_set_value_failed".to_owned(),
                reason: format!("SetValue failed: {e}"),
            }),
        }
    }
}

fn exec_uia_focus(
    uia: &IUIAutomation,
    obs: &Observation,
    expected: &AxElement,
    background: bool,
) -> ActOutcome {
    if expected.is_password {
        return ActOutcome::Refused {
            code: "password_field".to_owned(),
            reason: "secure password fields are never focused by element".to_owned(),
        };
    }
    if background {
        return ActOutcome::Refused {
            code: "background_focus".to_owned(),
            reason: "focus #N is refused in Background mode to avoid stealing foreground focus"
                .to_owned(),
        };
    }
    let (meta, el) = match unsafe { find_live_element_early(uia, obs, expected) } {
        Ok(Some(v)) => v,
        Ok(None) => {
            return ActOutcome::StaleTarget {
                reason: format!("element #{} moved or disappeared", expected.id),
            };
        }
        Err(e) => {
            return ActOutcome::Refused {
                code: "uia_unavailable".to_owned(),
                reason: e.to_string(),
            };
        }
    };
    if meta.is_password {
        return ActOutcome::Refused {
            code: "password_field".to_owned(),
            reason: "secure password fields are never focused by element".to_owned(),
        };
    }
    // SAFETY: Valid non-password element in Drive mode.
    match unsafe { el.SetFocus() } {
        Ok(()) => ActOutcome::Applied {
            via: "uia_focus".to_owned(),
            verified: false,
        },
        Err(e) => ActOutcome::Refused {
            code: "focus_failed".to_owned(),
            reason: format!("SetFocus failed: {e}"),
        },
    }
}

fn exec_uia_scroll(
    uia: &IUIAutomation,
    obs: &Observation,
    expected: &AxElement,
    direction: ScrollDir,
    amount: u32,
) -> ActOutcome {
    let (_meta, el) = match unsafe { find_live_element_early(uia, obs, expected) } {
        Ok(Some(v)) => v,
        Ok(None) => {
            return ActOutcome::StaleTarget {
                reason: format!("element #{} moved or disappeared", expected.id),
            };
        }
        Err(e) => {
            return ActOutcome::Refused {
                code: "uia_unavailable".to_owned(),
                reason: e.to_string(),
            };
        }
    };
    // SAFETY: ScrollPattern query/invocation on live UIA element.
    unsafe {
        let Ok(scroll) = el.GetCurrentPatternAs::<IUIAutomationScrollPattern>(UIA_ScrollPatternId)
        else {
            return ActOutcome::Refused {
                code: "unsupported_scroll".to_owned(),
                reason: format!("element #{} has no ScrollPattern", expected.id),
            };
        };
        let vertical = match direction {
            ScrollDir::Up => ScrollAmount_LargeDecrement,
            ScrollDir::Down => ScrollAmount_LargeIncrement,
        };
        let steps = amount.clamp(1, 10);
        for _ in 0..steps {
            if let Err(e) = scroll.Scroll(ScrollAmount_NoAmount, vertical) {
                return ActOutcome::Refused {
                    code: "scroll_failed".to_owned(),
                    reason: format!("ScrollPattern.Scroll failed: {e}"),
                };
            }
        }
    }
    ActOutcome::Applied {
        via: "uia_scroll".to_owned(),
        verified: false,
    }
}

fn uia_worker(rx: std::sync::mpsc::Receiver<UiaReq>) {
    // SAFETY: COM is initialized MTA on this thread and uninitialized before exit.
    let hr = unsafe { CoInitializeEx(None, COINIT_MULTITHREADED) };
    let should_uninit = hr.is_ok();
    let uia: Option<IUIAutomation> =
        unsafe { CoCreateInstance(&CUIAutomation, None, CLSCTX_INPROC_SERVER).ok() };

    for req in rx {
        match req {
            UiaReq::Shutdown => break,
            UiaReq::Press {
                obs,
                element,
                background,
                reply,
            } => {
                let out = match &uia {
                    Some(u) => exec_uia_press(u, &obs, &element, background),
                    None => ActOutcome::Refused {
                        code: "uia_unavailable".to_owned(),
                        reason: "CUIAutomation unavailable on COM thread".to_owned(),
                    },
                };
                let _ = reply.send(out);
            }
            UiaReq::TypeEl {
                obs,
                element,
                text,
                background,
                reply,
            } => {
                let out = match &uia {
                    Some(u) => exec_uia_type_el(u, &obs, &element, &text, background),
                    None => Ok(ActOutcome::Refused {
                        code: "uia_unavailable".to_owned(),
                        reason: "CUIAutomation unavailable on COM thread".to_owned(),
                    }),
                };
                let _ = reply.send(out);
            }
            UiaReq::Focus {
                obs,
                element,
                background,
                reply,
            } => {
                let out = match &uia {
                    Some(u) => exec_uia_focus(u, &obs, &element, background),
                    None => ActOutcome::Refused {
                        code: "uia_unavailable".to_owned(),
                        reason: "CUIAutomation unavailable on COM thread".to_owned(),
                    },
                };
                let _ = reply.send(out);
            }
            UiaReq::ScrollEl {
                obs,
                element,
                direction,
                amount,
                reply,
            } => {
                let out = match &uia {
                    Some(u) => exec_uia_scroll(u, &obs, &element, direction, amount),
                    None => ActOutcome::Refused {
                        code: "uia_unavailable".to_owned(),
                        reason: "CUIAutomation unavailable on COM thread".to_owned(),
                    },
                };
                let _ = reply.send(out);
            }
            UiaReq::ReadValue {
                target,
                name,
                reply,
            } => {
                let val = uia.as_ref().and_then(|u| unsafe {
                    let live = read_live_subtree_elements(u, target).ok()?;
                    let (_, el) = live.iter().find(|(m, _)| !m.is_password && m.name == name)?;
                    if let Ok(vp) = el.GetCurrentPatternAs::<IUIAutomationValuePattern>(UIA_ValuePatternId) {
                        if let Ok(s) = vp.CurrentValue() {
                            return Some(s.to_string());
                        }
                    }
                    el.CachedName().ok().map(|s| s.to_string())
                });
                let _ = reply.send(val);
            }
            UiaReq::Snapshot { target, reply } => {
                let res = match &uia {
                    Some(u) => unsafe {
                        read_live_subtree_elements(u, target)
                            .map(|items| items.into_iter().map(|(meta, _)| meta).collect())
                    },
                    None => Err(DiveError::UiaUnavailable(
                        "CUIAutomation unavailable on COM thread".to_owned(),
                    )),
                };
                let _ = reply.send(res);
            }
        }
    }

    // SAFETY: Release COM interfaces before CoUninitialize tears down COM.
    drop(uia);
    if should_uninit {
        // SAFETY: Balanced with successful CoInitializeEx on this thread.
        unsafe { CoUninitialize() };
    }
}

/// Safe static allowlist of built-in Windows 11 apps (many lack Start-menu `.lnk`
/// shortcuts because they ship as UWP/Store packages or System32 stubs).
/// Never passes arbitrary user/model strings into a shell or `Command::new`.
pub fn builtin_windows_app(app_name: &str) -> Option<(&'static str, Option<&'static str>)> {
    let key = app_name.trim().to_ascii_lowercase();
    match key.as_str() {
        "calculator" | "calc" | "calc.exe" => Some(("calc.exe", None)),
        "notepad" | "notepad.exe" => Some(("notepad.exe", None)),
        "paint" | "mspaint" | "mspaint.exe" => Some(("mspaint.exe", None)),
        "explorer" | "file explorer" | "explorer.exe" | "files" | "file manager"
        | "windows explorer" | "my computer" | "this pc" => Some(("explorer.exe", None)),
        "terminal" | "windows terminal" | "wt" | "wt.exe" => Some(("wt.exe", None)),
        "snipping tool" | "snippingtool" | "snippingtool.exe" => Some(("SnippingTool.exe", None)),
        "settings" | "system settings" => Some(("explorer.exe", Some("ms-settings:"))),
        "clock" | "alarms" | "alarms & clock" => Some(("explorer.exe", Some("ms-clock:"))),
        "photos" => Some(("explorer.exe", Some("ms-photos:"))),
        "store" | "microsoft store" => Some(("explorer.exe", Some("ms-windows-store:"))),
        _ => None,
    }
}

/// Normalize friendly aliases onto their Start-menu shortcut stem without
/// allowing any shell/admin executable name.
pub fn normalize_shortcut_needle(app_name: &str) -> String {
    let key = app_name.trim().to_ascii_lowercase();
    match key.as_str() {
        "vs code" | "vscode" | "visual studio code" => "visual studio code".to_owned(),
        _ => key,
    }
}

fn find_start_menu_shortcut(app_name: &str) -> (Option<PathBuf>, bool) {
    let needle = normalize_shortcut_needle(app_name);
    if needle.is_empty() {
        return (None, false);
    }
    let mut roots = Vec::new();
    if let Ok(pd) = std::env::var("ProgramData") {
        roots.push(Path::new(&pd).join(r"Microsoft\Windows\Start Menu\Programs"));
    }
    if let Ok(ad) = std::env::var("APPDATA") {
        roots.push(Path::new(&ad).join(r"Microsoft\Windows\Start Menu\Programs"));
    }
    let mut best: Option<PathBuf> = None;
    let mut exact = false;
    for root in roots {
        scan_shortcuts(&root, &needle, &mut best, &mut exact);
        if exact {
            break;
        }
    }
    (best, exact)
}

fn scan_shortcuts(dir: &Path, needle: &str, best: &mut Option<PathBuf>, exact: &mut bool) {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        if *exact {
            return;
        }
        let path = entry.path();
        if path.is_dir() {
            scan_shortcuts(&path, needle, best, exact);
            continue;
        }
        let is_lnk = path
            .extension()
            .and_then(|e| e.to_str())
            .is_some_and(|e| e.eq_ignore_ascii_case("lnk"));
        if !is_lnk {
            continue;
        }
        let stem = path
            .file_stem()
            .and_then(|s| s.to_str())
            .map(|s| s.to_ascii_lowercase())
            .unwrap_or_default();
        if stem == needle {
            *best = Some(path);
            *exact = true;
            return;
        }
        if best.is_none() && stem.contains(needle) {
            *best = Some(path);
        }
    }
}

/// R1 hard-deny check for shell/admin app names, paths, and script extensions
/// so `open "..."` can never spawn a command prompt, PowerShell, registry
/// editor, script host, or arbitrary executable path via Start-menu shortcuts.
pub fn is_blocked_shell_app(name: &str) -> bool {
    let trimmed = name.trim();
    if trimmed.is_empty() {
        return false;
    }
    if trimmed.contains('\\') || trimmed.contains('/') || trimmed.contains(':') {
        return true;
    }
    let lower = trimmed.to_ascii_lowercase();
    let without_lnk = lower.strip_suffix(".lnk").unwrap_or(&lower);
    if [".bat", ".cmd", ".ps1", ".vbs", ".js", ".hta"]
        .iter()
        .any(|ext| without_lnk.ends_with(ext))
    {
        return true;
    }
    let stem = without_lnk.strip_suffix(".exe").unwrap_or(without_lnk).trim();
    matches!(
        stem,
        "cmd"
            | "command prompt"
            | "powershell"
            | "windows powershell"
            | "powershell ise"
            | "powershell_ise"
            | "pwsh"
            | "regedit"
            | "registry editor"
            | "wscript"
            | "cscript"
            | "mshta"
    ) || stem.contains("command prompt")
        || stem.contains("powershell")
        || stem.contains("registry editor")
}

fn exec_open(target: &OpenTarget) -> ActOutcome {
    match target {
        OpenTarget::Url { url } => {
            let trimmed = url.trim();
            let lower = trimmed.to_ascii_lowercase();
            if !lower.starts_with("http://") && !lower.starts_with("https://") {
                return ActOutcome::Refused {
                    code: "invalid_scheme".to_owned(),
                    reason: format!("only http:// and https:// URLs are allowed, got '{trimmed}'"),
                };
            }
            // Open URL via explorer without invoking cmd/PowerShell shell parsing.
            match std::process::Command::new("rundll32.exe")
                .args(["url.dll,FileProtocolHandler", trimmed])
                .spawn()
            {
                Ok(_) => ActOutcome::Applied {
                    via: "open_url".to_owned(),
                    verified: false,
                },
                Err(e) => ActOutcome::Refused {
                    code: "open_failed".to_owned(),
                    reason: format!("failed to open URL: {e}"),
                },
            }
        }
        OpenTarget::App { name } => {
            if is_blocked_shell_app(name) {
                return ActOutcome::Refused {
                    code: "blocked_shell_app".to_owned(),
                    reason: format!("shell or admin app '{name}' is blocked by R1 policy"),
                };
            }
            // Precedence: static built-in Windows 11 allowlist -> exact Start-menu shortcut -> substring shortcut.
            // Checking the built-in allowlist first prevents third-party shortcuts (e.g. "7-Zip File Manager.lnk")
            // from hijacking names like "file manager" or "calculator".
            let spawn_res = if let Some((exe, arg)) = builtin_windows_app(name) {
                let mut cmd = std::process::Command::new(exe);
                if let Some(a) = arg {
                    cmd.arg(a);
                }
                cmd.spawn()
            } else {
                let (lnk, _is_exact) = find_start_menu_shortcut(name);
                if let Some(ref lnk_path) = lnk {
                    if let Some(stem) = lnk_path.file_stem().and_then(|s| s.to_str()) {
                        if is_blocked_shell_app(stem) {
                            return ActOutcome::Refused {
                                code: "blocked_shell_app".to_owned(),
                                reason: format!(
                                    "resolved shortcut '{stem}' is blocked by R1 policy"
                                ),
                            };
                        }
                    }
                    std::process::Command::new("explorer.exe")
                        .arg(lnk_path)
                        .spawn()
                } else {
                    return ActOutcome::Refused {
                        code: "open_not_found".to_owned(),
                        reason: format!("no Start-menu shortcut or built-in app found for '{name}'"),
                    };
                }
            };
            match spawn_res {
                Ok(_) => ActOutcome::Applied {
                    via: "open_app".to_owned(),
                    verified: false,
                },
                Err(e) => ActOutcome::Refused {
                    code: "open_failed".to_owned(),
                    reason: format!("failed to launch '{name}': {e}"),
                },
            }
        }
    }
}

/// Thread-safe Windows Hands engine owning one dedicated UIA COM thread,
/// a tagged `SendInput` injector, and single-use `ObsId` tracking.
pub struct WinHands {
    uia_tx: Sender<UiaReq>,
    uia_thread: Mutex<Option<std::thread::JoinHandle<()>>>,
    input: Mutex<WinInput>,
    observations: Mutex<HashMap<ObsId, StoredObs>>,
    hooks: Option<Arc<HookMonitor>>,
}

impl WinHands {
    pub fn new(hooks: Option<Arc<HookMonitor>>) -> DiveResult<Self> {
        let (uia_tx, uia_rx) = channel();
        let handle = std::thread::Builder::new()
            .name("maos-dive-uia".into())
            .spawn(move || uia_worker(uia_rx))
            .map_err(|e| DiveError::Internal(format!("failed to spawn UIA thread: {e}")))?;
        Ok(Self {
            uia_tx,
            uia_thread: Mutex::new(Some(handle)),
            input: Mutex::new(WinInput::new()),
            observations: Mutex::new(HashMap::new()),
            hooks,
        })
    }

    pub fn register_observation(&self, obs: &Observation) {
        if let Ok(mut map) = self.observations.lock() {
            // Keep memory bounded if caller abandons old observations.
            map.retain(|_, v| v.registered_at.elapsed() <= MAX_OBS_AGE * 2);
            map.insert(
                obs.obs_id.clone(),
                StoredObs {
                    obs: obs.clone(),
                    registered_at: Instant::now(),
                },
            );
        }
    }

    pub fn release_all(&self) -> Vec<String> {
        self.input
            .lock()
            .map(|mut inp| inp.release_all())
            .unwrap_or_default()
    }

    /// Read the UIA elements of `target` on the dedicated COM thread.
    pub fn snapshot_elements(&self, target: Target) -> DiveResult<Vec<AxElement>> {
        let (tx, rx) = channel();
        self.uia_tx
            .send(UiaReq::Snapshot { target, reply: tx })
            .map_err(|_| DiveError::UiaUnavailable("UIA thread stopped".to_owned()))?;
        rx.recv()
            .map_err(|_| DiveError::UiaUnavailable("UIA thread dropped reply".to_owned()))?
    }

    /// Read a non-password element's current value or name by exact UIA name.
    pub fn read_element_value(&self, target: Target, name: &str) -> Option<String> {
        let (tx, rx) = channel();
        self.uia_tx
            .send(UiaReq::ReadValue {
                target,
                name: name.to_owned(),
                reply: tx,
            })
            .ok()?;
        rx.recv().ok().flatten()
    }

    /// Execute one OS verb against `obs_id`.
    /// Enforces CONTRACTS A2 (loop verbs -> `InvalidCommand`), single-use
    /// consumption *before* side effects (including in `DryRun`), target/foreground
    /// checks, Background focus refusal, and never auto-retries side effects.
    pub fn act(&self, obs_id: &ObsId, cmd: &Command, mode: Mode) -> DiveResult<ActOutcome> {
        validate_os_verb(cmd)?;

        if let Some(ref h) = self.hooks {
            if h.is_stopped() {
                let reason = h.stop_reason().unwrap_or_else(|| "stopped".to_owned());
                let _ = self.release_all();
                return Err(DiveError::Cancelled(reason));
            }
        }

        // Consume obs_id BEFORE any OS side effect (including in DryRun).
        let stored = {
            let mut map = self
                .observations
                .lock()
                .map_err(|_| DiveError::Internal("observation store poisoned".to_owned()))?;
            consume_obs_id_from(&mut map, obs_id, MAX_OBS_AGE)?
        };
        let obs = &stored.obs;

        if mode == Mode::DryRun {
            return Ok(execute_dry_run(obs, cmd));
        }

        if let Err(err) = verify_target_alive(obs.target) {
            return Ok(ActOutcome::StaleTarget {
                reason: err.to_string(),
            });
        }

        if mode == Mode::Drive {
            if let Some(ref h) = self.hooks {
                if h.is_paused() {
                    return Ok(ActOutcome::Refused {
                        code: "user_takeover".to_owned(),
                        reason: "Drive paused after user input".to_owned(),
                    });
                }
                h.set_drive_active(true);
            }
        }

        let outcome = self.dispatch_live(obs, cmd, mode);

        if mode == Mode::Drive {
            if let Some(ref h) = self.hooks {
                h.set_drive_active(false);
            }
        }

        Ok(outcome)
    }

    fn dispatch_live(&self, obs: &Observation, cmd: &Command, mode: Mode) -> ActOutcome {
        let background = mode == Mode::Background;
        match cmd {
            Command::Press { target_el } => {
                let Some(el) = obs.element(*target_el) else {
                    return ActOutcome::Refused {
                        code: "unknown_element".to_owned(),
                        reason: format!("element #{target_el} not in observation"),
                    };
                };
                let (tx, rx) = channel();
                if self
                    .uia_tx
                    .send(UiaReq::Press {
                        obs: obs.clone(),
                        element: el.clone(),
                        background,
                        reply: tx,
                    })
                    .is_err()
                {
                    return ActOutcome::Refused {
                        code: "uia_unavailable".to_owned(),
                        reason: "UIA thread stopped".to_owned(),
                    };
                }
                rx.recv().unwrap_or_else(|_| ActOutcome::Refused {
                    code: "uia_unavailable".to_owned(),
                    reason: "UIA thread dropped reply".to_owned(),
                })
            }
            Command::TypeEl { target_el, text } => {
                let Some(el) = obs.element(*target_el) else {
                    return ActOutcome::Refused {
                        code: "unknown_element".to_owned(),
                        reason: format!("element #{target_el} not in observation"),
                    };
                };
                let (tx, rx) = channel();
                if self
                    .uia_tx
                    .send(UiaReq::TypeEl {
                        obs: obs.clone(),
                        element: el.clone(),
                        text: text.clone(),
                        background,
                        reply: tx,
                    })
                    .is_err()
                {
                    return ActOutcome::Refused {
                        code: "uia_unavailable".to_owned(),
                        reason: "UIA thread stopped".to_owned(),
                    };
                }
                match rx.recv() {
                    Ok(Ok(out)) => out,
                    Ok(Err(())) => {
                        // Drive mode focused element via UIA; now inject 15 ms/char.
                        self.input
                            .lock()
                            .map(|mut inp| inp.type_text(obs.target, text))
                            .unwrap_or_else(|_| ActOutcome::Refused {
                                code: "input_lock".to_owned(),
                                reason: "input lock poisoned".to_owned(),
                            })
                    }
                    Err(_) => ActOutcome::Refused {
                        code: "uia_unavailable".to_owned(),
                        reason: "UIA thread dropped reply".to_owned(),
                    },
                }
            }
            Command::Focus { target_el } => {
                let Some(el) = obs.element(*target_el) else {
                    return ActOutcome::Refused {
                        code: "unknown_element".to_owned(),
                        reason: format!("element #{target_el} not in observation"),
                    };
                };
                let (tx, rx) = channel();
                if self
                    .uia_tx
                    .send(UiaReq::Focus {
                        obs: obs.clone(),
                        element: el.clone(),
                        background,
                        reply: tx,
                    })
                    .is_err()
                {
                    return ActOutcome::Refused {
                        code: "uia_unavailable".to_owned(),
                        reason: "UIA thread stopped".to_owned(),
                    };
                }
                rx.recv().unwrap_or_else(|_| ActOutcome::Refused {
                    code: "uia_unavailable".to_owned(),
                    reason: "UIA thread dropped reply".to_owned(),
                })
            }
            Command::Click {
                x,
                y,
                button,
                double,
            } => {
                if background {
                    return ActOutcome::Refused {
                        code: "drive_only".to_owned(),
                        reason: "pixel click requires Drive mode — switch Dive to Drive mode".to_owned(),
                    };
                }
                self.input
                    .lock()
                    .map(|mut inp| inp.click(obs, *x, *y, *button, *double))
                    .unwrap_or_else(|_| ActOutcome::Refused {
                        code: "input_lock".to_owned(),
                        reason: "input lock poisoned".to_owned(),
                    })
            }
            Command::TypeText { text } => {
                if background {
                    return ActOutcome::Refused {
                        code: "drive_only".to_owned(),
                        reason: "type without element requires Drive mode — switch Dive to Drive mode".to_owned(),
                    };
                }
                self.input
                    .lock()
                    .map(|mut inp| inp.type_text(obs.target, text))
                    .unwrap_or_else(|_| ActOutcome::Refused {
                        code: "input_lock".to_owned(),
                        reason: "input lock poisoned".to_owned(),
                    })
            }
            Command::Key { keys } => {
                if background {
                    return ActOutcome::Refused {
                        code: "drive_only".to_owned(),
                        reason: "key chord requires Drive mode — switch Dive to Drive mode".to_owned(),
                    };
                }
                self.input
                    .lock()
                    .map(|mut inp| inp.key_chord(obs.target, keys))
                    .unwrap_or_else(|_| ActOutcome::Refused {
                        code: "input_lock".to_owned(),
                        reason: "input lock poisoned".to_owned(),
                    })
            }
            Command::Scroll {
                target,
                direction,
                amount,
            } => match target {
                ScrollTarget::Element { id } => {
                    let Some(el) = obs.element(*id) else {
                        return ActOutcome::Refused {
                            code: "unknown_element".to_owned(),
                            reason: format!("element #{id} not in observation"),
                        };
                    };
                    if background {
                        let (tx, rx) = channel();
                        if self
                            .uia_tx
                            .send(UiaReq::ScrollEl {
                                obs: obs.clone(),
                                element: el.clone(),
                                direction: *direction,
                                amount: *amount,
                                reply: tx,
                            })
                            .is_err()
                        {
                            return ActOutcome::Refused {
                                code: "uia_unavailable".to_owned(),
                                reason: "UIA thread stopped".to_owned(),
                            };
                        }
                        rx.recv().unwrap_or_else(|_| ActOutcome::Refused {
                            code: "uia_unavailable".to_owned(),
                            reason: "UIA thread dropped reply".to_owned(),
                        })
                    } else {
                        let (cx, cy) = el.rect.center();
                        self.input
                            .lock()
                            .map(|mut inp| inp.scroll_at(obs, cx, cy, *direction, *amount))
                            .unwrap_or_else(|_| ActOutcome::Refused {
                                code: "input_lock".to_owned(),
                                reason: "input lock poisoned".to_owned(),
                            })
                    }
                }
                ScrollTarget::Point { x, y } => {
                    if background {
                        return ActOutcome::Refused {
                            code: "drive_only".to_owned(),
                            reason: "scroll by coordinate requires Drive mode — switch Dive to Drive mode".to_owned(),
                        };
                    }
                    self.input
                        .lock()
                        .map(|mut inp| inp.scroll_at(obs, *x, *y, *direction, *amount))
                        .unwrap_or_else(|_| ActOutcome::Refused {
                            code: "input_lock".to_owned(),
                            reason: "input lock poisoned".to_owned(),
                        })
                }
            },
            Command::Open { target } => exec_open(target),
            _ => ActOutcome::Refused {
                code: "invalid_command".to_owned(),
                reason: "loop-control verb rejected".to_owned(),
            },
        }
    }
}

impl Drop for WinHands {
    fn drop(&mut self) {
        let _ = self.release_all();
        let _ = self.uia_tx.send(UiaReq::Shutdown);
        if let Ok(mut slot) = self.uia_thread.lock() {
            if let Some(handle) = slot.take() {
                let _ = handle.join();
            }
        }
    }
}

/// Restore/show a window by HWND (helper for tests and app switching).
pub fn bring_to_foreground(hwnd: usize) {
    // SAFETY: Standard Win32 calls on a caller-supplied HWND.
    unsafe {
        let h = HWND(hwnd as *mut c_void);
        let _ = ShowWindow(h, SW_SHOWNORMAL);
        let _ = windows::Win32::UI::WindowsAndMessaging::SetForegroundWindow(h);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::command::ClickButton;
    use std::process::{Child, Command as ProcCommand};
    use std::sync::Mutex as StdMutex;
    use windows::Win32::Foundation::LPARAM;
    use windows::Win32::UI::Input::KeyboardAndMouse::{
        SendInput, INPUT, INPUT_0, INPUT_KEYBOARD, INPUT_MOUSE, KEYBDINPUT, KEYEVENTF_KEYUP,
        MOUSEEVENTF_MOVE, MOUSEINPUT, VIRTUAL_KEY,
    };
    use windows::Win32::UI::WindowsAndMessaging::{
        EnumWindows, GetForegroundWindow, GetWindowRect, GetWindowTextW,
    };

    static DESKTOP_TEST_LOCK: StdMutex<()> = StdMutex::new(());

    #[test]
    fn press_pattern_precedence_and_background_focus_refusal() {
        let all = Patterns {
            invoke: true,
            toggle: true,
            selection_item: true,
            expand_collapse: true,
            value: false,
            default_action: true,
        };
        assert_eq!(plan_press_or_focus("button", false, all, true).unwrap(), UiaAct::Invoke);
        let p = Patterns { invoke: false, ..all };
        assert_eq!(plan_press_or_focus("checkbox", false, p, true).unwrap(), UiaAct::Toggle);
        let p = Patterns { toggle: false, ..p };
        assert_eq!(plan_press_or_focus("tab", false, p, true).unwrap(), UiaAct::Select);
        let p = Patterns { selection_item: false, ..p };
        assert_eq!(plan_press_or_focus("treeitem", false, p, true).unwrap(), UiaAct::Expand);
        let p = Patterns { expand_collapse: false, ..p };
        assert_eq!(plan_press_or_focus("button", false, p, true).unwrap(), UiaAct::DefaultAction);

        let err = plan_press_or_focus(
            "field",
            false,
            Patterns {
                value: true,
                ..Default::default()
            },
            true,
        )
        .unwrap_err();
        assert_eq!(err.0, "background_focus");
        assert_eq!(
            plan_press_or_focus(
                "field",
                false,
                Patterns {
                    value: true,
                    ..Default::default()
                },
                false
            )
            .unwrap(),
            UiaAct::Focus
        );
        let err = plan_press_or_focus("field", true, all, false).unwrap_err();
        assert_eq!(err.0, "password_field");
    }

    #[test]
    fn loop_verbs_return_invalid_command() {
        for cmd in [
            Command::Wait { ms: 100 },
            Command::Inspect {
                x: 0,
                y: 0,
                w: 10,
                h: 10,
            },
            Command::Ask {
                question: "hi".into(),
            },
            Command::Say { text: "ok".into() },
            Command::Done {
                summary: "done".into(),
            },
            Command::Fail {
                reason: "no".into(),
            },
        ] {
            assert!(matches!(
                validate_os_verb(&cmd),
                Err(DiveError::InvalidCommand(_))
            ));
        }
        assert!(validate_os_verb(&Command::Open {
            target: OpenTarget::Url {
                url: "https://example.com".into()
            }
        })
        .is_ok());
    }

    #[test]
    fn dry_run_describes_action_and_consumes_obs_id() {
        let obs = Observation {
            obs_id: ObsId::mint(),
            target: Target::new(1, 1, 1),
            captured_at_ms: 0,
            frame_jpeg: Vec::new(),
            frame_width: 100,
            frame_height: 100,
            physical_left: 0,
            physical_top: 0,
            physical_width: 100,
            physical_height: 100,
            dpi_scale: 1.0,
            foreground_hwnd: 1,
            elements: vec![AxElement {
                id: 1,
                role: "button".into(),
                name: "OK".into(),
                value_preview: None,
                is_password: false,
                enabled: true,
                rect: Rect::new(0, 0, 10, 10),
                in_dialog: false,
                patterns: vec!["Invoke".into()],
            }],
            password_rects_redacted: 0,
        };
        let hands = WinHands::new(None).unwrap();
        hands.register_observation(&obs);
        let out = hands
            .act(&obs.obs_id, &Command::Press { target_el: 1 }, Mode::DryRun)
            .unwrap();
        assert!(matches!(out, ActOutcome::DryRun { .. }));
        // Second call with same ObsId must fail as StaleObservation.
        let err = hands
            .act(&obs.obs_id, &Command::Press { target_el: 1 }, Mode::DryRun)
            .unwrap_err();
        assert!(matches!(err, DiveError::StaleObservation(_)));
    }

    struct FixtureGuard {
        child: Child,
        target: Target,
    }

    impl Drop for FixtureGuard {
        fn drop(&mut self) {
            let _ = self.child.kill();
            let _ = self.child.wait();
        }
    }

    unsafe extern "system" fn find_by_title(hwnd: HWND, lparam: LPARAM) -> windows::core::BOOL {
        // SAFETY: lparam points to &mut (String, Option<(u32, usize)>).
        let state = unsafe { &mut *(lparam.0 as *mut (String, Option<(u32, usize)>)) };
        let mut buf = [0u16; 256];
        let n = unsafe { GetWindowTextW(hwnd, &mut buf) };
        if n > 0 {
            let title = String::from_utf16_lossy(&buf[..n as usize]);
            if title == state.0 {
                let mut pid = 0u32;
                unsafe { GetWindowThreadProcessId(hwnd, Some(&mut pid)) };
                state.1 = Some((pid, hwnd.0 as usize));
                return windows::core::BOOL(0);
            }
        }
        windows::core::BOOL(1)
    }

    fn spawn_fixture() -> FixtureGuard {
        let exe = std::env::current_exe()
            .unwrap()
            .parent()
            .unwrap()
            .parent()
            .unwrap()
            .join("examples")
            .join("dive_fixture.exe");
        assert!(
            exe.is_file(),
            "build dive_fixture first: cargo build --offline -j 2 -p sovereign-dive --example dive_fixture (missing {})",
            exe.display()
        );
        let mut child = ProcCommand::new(&exe).spawn().unwrap();
        let pid = child.id();
        let deadline = Instant::now() + Duration::from_secs(5);
        while Instant::now() < deadline {
            let mut state = ("MAOS Dive Fixture".to_owned(), None::<(u32, usize)>);
            unsafe {
                let _ = EnumWindows(
                    Some(find_by_title),
                    LPARAM(&mut state as *mut _ as isize),
                );
            }
            if let Some((found_pid, hwnd)) = state.1 {
                if found_pid == pid {
                    let start = process_start_time(pid).unwrap_or(0);
                    bring_to_foreground(hwnd);
                    std::thread::sleep(Duration::from_millis(120));
                    return FixtureGuard {
                        child,
                        target: Target::new(pid, start, hwnd),
                    };
                }
            }
            std::thread::sleep(Duration::from_millis(50));
        }
        let _ = child.kill();
        let _ = child.wait();
        panic!("timed out waiting for MAOS Dive Fixture window");
    }

    fn build_obs(hands: &WinHands, target: Target) -> Observation {
        let mut r = RECT::default();
        unsafe {
            GetWindowRect(HWND(target.hwnd as *mut c_void), &mut r).unwrap();
        }
        let w = (r.right - r.left).max(1) as u32;
        let h = (r.bottom - r.top).max(1) as u32;
        let mut elements = hands.snapshot_elements(target).unwrap();
        for el in &mut elements {
            el.rect = Rect::new(
                el.rect.x - r.left,
                el.rect.y - r.top,
                el.rect.w,
                el.rect.h,
            );
        }
        Observation {
            obs_id: ObsId::mint(),
            target,
            captured_at_ms: 0,
            frame_jpeg: Vec::new(),
            frame_width: w,
            frame_height: h,
            physical_left: r.left,
            physical_top: r.top,
            physical_width: w,
            physical_height: h,
            dpi_scale: 1.0,
            foreground_hwnd: unsafe { GetForegroundWindow().0 as usize },
            elements,
            password_rects_redacted: 0,
        }
    }

    fn send_untagged_escape() {
        let inputs = [
            INPUT {
                r#type: INPUT_KEYBOARD,
                Anonymous: INPUT_0 {
                    ki: KEYBDINPUT {
                        wVk: VIRTUAL_KEY(0x1B),
                        wScan: 0,
                        dwFlags: Default::default(),
                        time: 0,
                        dwExtraInfo: 0,
                    },
                },
            },
            INPUT {
                r#type: INPUT_KEYBOARD,
                Anonymous: INPUT_0 {
                    ki: KEYBDINPUT {
                        wVk: VIRTUAL_KEY(0x1B),
                        wScan: 0,
                        dwFlags: KEYEVENTF_KEYUP,
                        time: 0,
                        dwExtraInfo: 0,
                    },
                },
            },
        ];
        unsafe {
            SendInput(&inputs, std::mem::size_of::<INPUT>() as i32);
        }
    }

    fn send_untagged_mouse_move(dx: i32, dy: i32) {
        let inputs = [INPUT {
            r#type: INPUT_MOUSE,
            Anonymous: INPUT_0 {
                mi: MOUSEINPUT {
                    dx,
                    dy,
                    mouseData: 0,
                    dwFlags: MOUSEEVENTF_MOVE,
                    time: 0,
                    dwExtraInfo: 0,
                },
            },
        }];
        unsafe {
            SendInput(&inputs, std::mem::size_of::<INPUT>() as i32);
        }
    }

    #[test]
    #[ignore = "real desktop fixture test (run with --ignored win_hands)"]
    fn win_hands_background_drive_and_stale_obs() {
        let _guard = DESKTOP_TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let fixture = spawn_fixture();
        let hands = WinHands::new(None).unwrap();

        // Loop verbs return InvalidCommand.
        let obs0 = build_obs(&hands, fixture.target);
        hands.register_observation(&obs0);
        assert!(matches!(
            hands.act(&obs0.obs_id, &Command::Wait { ms: 10 }, Mode::Background),
            Err(DiveError::InvalidCommand(_))
        ));

        // Background Press on "OK".
        let obs1 = build_obs(&hands, fixture.target);
        let ok_id = obs1
            .elements
            .iter()
            .find(|e| e.role == "button" && e.name == "OK")
            .expect("OK button in UIA tree")
            .id;
        hands.register_observation(&obs1);
        let out = hands
            .act(&obs1.obs_id, &Command::Press { target_el: ok_id }, Mode::Background)
            .unwrap();
        assert!(matches!(out, ActOutcome::Applied { .. }), "out={out:?}");
        std::thread::sleep(Duration::from_millis(80));
        let status = hands
            .read_element_value(fixture.target, "Status: OK clicked")
            .unwrap_or_default();
        assert!(status.contains("OK clicked"), "status={status:?}");

        // Stale/reused obs_id refused.
        assert!(matches!(
            hands.act(&obs1.obs_id, &Command::Press { target_el: ok_id }, Mode::Background),
            Err(DiveError::StaleObservation(_))
        ));

        // Background TypeEl via ValuePattern.SetValue on plain edit box.
        let obs2 = build_obs(&hands, fixture.target);
        let edit_id = obs2
            .elements
            .iter()
            .find(|e| e.role == "field" && !e.is_password)
            .expect("plain edit field")
            .id;
        hands.register_observation(&obs2);
        let out = hands
            .act(
                &obs2.obs_id,
                &Command::TypeEl {
                    target_el: edit_id,
                    text: "hello-bg".into(),
                },
                Mode::Background,
            )
            .unwrap();
        assert!(
            matches!(out, ActOutcome::Applied { ref via, .. } if via == "uia_set_value"),
            "out={out:?}"
        );

        // Background Focus refused.
        let obs3 = build_obs(&hands, fixture.target);
        hands.register_observation(&obs3);
        let out = hands
            .act(&obs3.obs_id, &Command::Focus { target_el: edit_id }, Mode::Background)
            .unwrap();
        assert!(
            matches!(out, ActOutcome::Refused { ref code, .. } if code == "background_focus"),
            "out={out:?}"
        );

        // Open invalid scheme refused.
        let obs4 = build_obs(&hands, fixture.target);
        hands.register_observation(&obs4);
        let out = hands
            .act(
                &obs4.obs_id,
                &Command::Open {
                    target: OpenTarget::Url {
                        url: "file:///C:/Windows/System32/cmd.exe".into(),
                    },
                },
                Mode::Background,
            )
            .unwrap();
        assert!(
            matches!(out, ActOutcome::Refused { ref code, .. } if code == "invalid_scheme"),
            "out={out:?}"
        );

        // Drive Click on "Apply" button.
        bring_to_foreground(fixture.target.hwnd);
        std::thread::sleep(Duration::from_millis(80));
        let obs5 = build_obs(&hands, fixture.target);
        let apply = obs5
            .elements
            .iter()
            .find(|e| e.role == "button" && e.name == "Apply")
            .expect("Apply button");
        let (cx, cy) = apply.rect.center();
        hands.register_observation(&obs5);
        let out = hands
            .act(
                &obs5.obs_id,
                &Command::Click {
                    x: cx,
                    y: cy,
                    button: ClickButton::Left,
                    double: false,
                },
                Mode::Drive,
            )
            .unwrap();
        assert!(matches!(out, ActOutcome::Applied { .. }), "out={out:?}");
        std::thread::sleep(Duration::from_millis(80));
        assert!(hands
            .read_element_value(fixture.target, "Status: Apply clicked")
            .is_some());

        // Zero held keys after Drive actions.
        assert!(!super::super::input::any_key_or_button_held(&super::super::input::GUARDED_VKS));
    }

    #[test]
    #[ignore = "real desktop fixture test R5 (run with --ignored win_hands)"]
    fn win_hands_r5_esc_twice_stops_within_150ms() {
        let _guard = DESKTOP_TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let fixture = spawn_fixture();
        let hooks = Arc::new(HookMonitor::start().unwrap());
        let hands = Arc::new(WinHands::new(Some(Arc::clone(&hooks))).unwrap());

        bring_to_foreground(fixture.target.hwnd);
        std::thread::sleep(Duration::from_millis(100));
        let obs = build_obs(&hands, fixture.target);
        let edit_id = obs
            .elements
            .iter()
            .find(|e| e.role == "field" && !e.is_password)
            .expect("plain edit field")
            .id;
        hands.register_observation(&obs);

        let hands_bg = Arc::clone(&hands);
        let obs_id = obs.obs_id.clone();
        let long_text = "x".repeat(120); // ~1.8s at 15ms/char
        let handle = std::thread::spawn(move || {
            hands_bg.act(
                &obs_id,
                &Command::TypeEl {
                    target_el: edit_id,
                    text: long_text,
                },
                Mode::Drive,
            )
        });

        std::thread::sleep(Duration::from_millis(150));
        send_untagged_escape();
        std::thread::sleep(Duration::from_millis(50));
        let t_second_esc = Instant::now();
        send_untagged_escape();

        let result = handle.join().unwrap().unwrap();
        let elapsed = t_second_esc.elapsed();
        assert!(
            elapsed <= Duration::from_millis(150),
            "R5 stop took {:?} (> 150 ms)",
            elapsed
        );
        assert!(hooks.is_stopped(), "HookMonitor must be stopped after Esc twice");
        assert!(
            !super::super::input::any_key_or_button_held(&super::super::input::GUARDED_VKS),
            "0 keys/buttons may remain held after R5 stop"
        );
        assert!(
            !matches!(result, ActOutcome::Applied { .. }),
            "typing must abort on Esc twice, got {result:?}"
        );
    }

    #[test]
    #[ignore = "real desktop fixture test R6 (run with --ignored win_hands)"]
    fn win_hands_r6_user_mouse_move_pauses_drive() {
        let _guard = DESKTOP_TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let fixture = spawn_fixture();
        let hooks = Arc::new(HookMonitor::start().unwrap());
        let hands = Arc::new(WinHands::new(Some(Arc::clone(&hooks))).unwrap());

        bring_to_foreground(fixture.target.hwnd);
        std::thread::sleep(Duration::from_millis(100));
        let obs = build_obs(&hands, fixture.target);
        let edit_id = obs
            .elements
            .iter()
            .find(|e| e.role == "field" && !e.is_password)
            .expect("plain edit field")
            .id;
        hands.register_observation(&obs);

        let hands_bg = Arc::clone(&hands);
        let obs_id = obs.obs_id.clone();
        let long_text = "y".repeat(80); // ~1.2s at 15ms/char
        let handle = std::thread::spawn(move || {
            hands_bg.act(
                &obs_id,
                &Command::TypeEl {
                    target_el: edit_id,
                    text: long_text,
                },
                Mode::Drive,
            )
        });

        std::thread::sleep(Duration::from_millis(150));
        send_untagged_mouse_move(25, 0);
        std::thread::sleep(Duration::from_millis(20));
        send_untagged_mouse_move(25, 0);

        let result = handle.join().unwrap().unwrap();
        assert!(hooks.is_paused(), "user mouse move must pause Drive");
        assert!(
            !super::super::input::any_key_or_button_held(&super::super::input::GUARDED_VKS),
            "0 keys/buttons may remain held after R6 pause"
        );
        assert!(
            !matches!(result, ActOutcome::Applied { .. }),
            "typing must stop on user mouse move, got {result:?}"
        );
    }

    #[test]
    fn builtin_windows_app_allowlist_covers_uwp_apps_and_blocks_shells() {
        assert_eq!(builtin_windows_app("calculator"), Some(("calc.exe", None)));
        assert_eq!(builtin_windows_app("Calc"), Some(("calc.exe", None)));
        assert_eq!(builtin_windows_app("Notepad"), Some(("notepad.exe", None)));
        assert_eq!(builtin_windows_app("paint"), Some(("mspaint.exe", None)));
        assert_eq!(builtin_windows_app("file manager"), Some(("explorer.exe", None)));
        assert_eq!(builtin_windows_app("File Manager"), Some(("explorer.exe", None)));
        assert_eq!(builtin_windows_app("windows explorer"), Some(("explorer.exe", None)));
        assert_eq!(builtin_windows_app("my computer"), Some(("explorer.exe", None)));
        assert_eq!(builtin_windows_app("this pc"), Some(("explorer.exe", None)));
        assert_eq!(
            builtin_windows_app("Settings"),
            Some(("explorer.exe", Some("ms-settings:")))
        );
        assert_eq!(builtin_windows_app("cmd"), None);
        assert_eq!(builtin_windows_app("powershell"), None);
        assert_eq!(builtin_windows_app("pwsh"), None);
        assert_eq!(builtin_windows_app("regedit"), None);
        assert_eq!(normalize_shortcut_needle("vs code"), "visual studio code");
        assert_eq!(normalize_shortcut_needle("VSCode"), "visual studio code");
        assert_eq!(
            normalize_shortcut_needle("Visual Studio Code"),
            "visual studio code"
        );
    }

    #[test]
    fn r1_exec_open_blocks_shell_and_admin_shortcuts_and_paths() {
        for blocked in [
            "cmd",
            "cmd.exe",
            "Command Prompt",
            "Command Prompt.lnk",
            "powershell",
            "Windows PowerShell",
            "Windows PowerShell (x86)",
            "PowerShell ISE",
            "powershell_ise.exe",
            "pwsh",
            "regedit",
            "Registry Editor",
            "wscript",
            "cscript",
            "mshta",
            r"C:\Windows\System32\cmd.exe",
            "scripts/evil.ps1",
            "run.bat",
            "dropper.vbs",
            "payload.js",
            "ui.hta",
            "helper.cmd",
        ] {
            assert!(is_blocked_shell_app(blocked), "expected blocked: {blocked}");
            let out = exec_open(&OpenTarget::App {
                name: blocked.to_owned(),
            });
            assert!(
                matches!(out, ActOutcome::Refused { ref code, .. } if code == "blocked_shell_app"),
                "expected blocked_shell_app for {blocked}, got {out:?}"
            );
        }

        for allowed in ["Notepad", "Calculator", "Explorer", "Settings", "Windows Terminal"] {
            assert!(!is_blocked_shell_app(allowed), "unexpectedly blocked: {allowed}");
        }
    }

    #[test]
    #[ignore = "real desktop hook-death fail-safe test (run with --ignored win_hands)"]
    fn win_hands_hook_thread_death_stops_run() {
        let _guard = DESKTOP_TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let hooks = HookMonitor::start().unwrap();
        hooks.simulate_unexpected_quit_for_test();
        assert!(hooks.is_stopped(), "hook death must trigger fail-safe stop");
        assert_eq!(hooks.stop_reason().as_deref(), Some("hook_dead"));
        assert_eq!(super::super::hooks::user_input_count(), u64::MAX);
    }
}
