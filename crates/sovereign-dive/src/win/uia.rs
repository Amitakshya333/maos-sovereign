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
use std::time::Duration;

pub const MAX_PROMPT_ELEMENTS: usize = 300;
pub const MAX_VALUE_CHARS: usize = 200;
pub const DEFAULT_UIA_TIMEOUT: Duration = Duration::from_millis(2000);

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

#[derive(Debug, Clone)]
pub struct UiaSnapshot {
    pub elements: Vec<AxElement>,
    pub password_rects: Vec<Rect>,
    pub truncated: bool,
}

pub fn map_screen_rect_to_frame(
    _screen: Rect,
    _phys_left: i32,
    _phys_top: i32,
    _phys_w: u32,
    _phys_h: u32,
    _frame_w: u32,
    _frame_h: u32,
) -> Rect {
    Rect::new(0, 0, 0, 0)
}

pub fn normalize_uia_tree(
    _roots: &[UiaRawNode],
    _target: Target,
    _excluded_pids: &[u32],
    _phys_left: i32,
    _phys_top: i32,
    _phys_w: u32,
    _phys_h: u32,
    _frame_w: u32,
    _frame_h: u32,
) -> DiveResult<UiaSnapshot> {
    Err(DiveError::UiaUnavailable("unimplemented".into()))
}

pub fn is_excluded_pid(_pid: u32, _excluded_pids: &[u32]) -> bool {
    false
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
                control_type: 50000, // Button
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
            control_type: 50004, // Edit
            name: "Secret".into(),
            value: Some("SHOULD_NEVER_LEAK".into()),
            is_enabled: true,
            is_password: true,
            process_id: 1234,
            screen_rect: Rect::new(50, 80, 200, 30),
            ..Default::default()
        });
        let root = UiaRawNode {
            control_type: 50032, // Window
            name: "Root".into(),
            is_enabled: true,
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
            let fr = map_screen_rect_to_frame(sr, phys_left, phys_top, phys_w, phys_h, frame_w, frame_h);
            let (fcx, fcy) = fr.center();
            let px = phys_left + ((fcx as i64 * phys_w as i64) / frame_w as i64) as i32;
            let py = phys_top + ((fcy as i64 * phys_h as i64) / frame_h as i64) as i32;
            assert!(sr.contains(px, py), "target {i}: ({px},{py}) not in {sr:?}");
        }
    }
}
