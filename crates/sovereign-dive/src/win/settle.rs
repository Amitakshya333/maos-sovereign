// Copyright (c) 2026 The OpenSkyDrive contributors
// Licensed under the MIT License (see LICENSE-MIT in upstream repository).
// ported from OpenSkyDrive/openskydrive@89050aa5878e8e5ff7879b233f4b4928f24fa69e:crates/osd-capture/src/lib.rs

//! Thumbnail-based visual change detection and settle loop for MAOS Dive.

use crate::types::Settle;
use std::time::Duration;

pub const THUMBNAIL_COLUMNS: usize = 64;
pub const THUMBNAIL_ROWS: usize = 40;
pub const CELL_THRESHOLD: u8 = 16;
pub const CHANGED_SHARE: f64 = 0.015;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PixelLayout {
    pub width: usize,
    pub height: usize,
    pub bytes_per_row: usize,
    pub bytes_per_pixel: usize,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SettleRule {
    pub at_least: Duration,
    pub still_for: Duration,
    pub at_most: Duration,
}

impl Default for SettleRule {
    fn default() -> Self {
        Self {
            at_least: Duration::from_millis(250),
            still_for: Duration::from_millis(200),
            at_most: Duration::from_millis(1200),
        }
    }
}

pub fn thumbnail(_pixels: &[u8], _layout: PixelLayout) -> Vec<u8> {
    Vec::new()
}

pub fn changed_ratio(_before: &[u8], _after: &[u8]) -> f32 {
    0.0
}

pub fn has_changed(_before: &[u8], _after: &[u8]) -> bool {
    false
}

pub fn is_same_screen(_before: &[u8], _after: &[u8]) -> bool {
    false
}

#[derive(Debug)]
pub struct Settler {
    _rule: SettleRule,
}

impl Settler {
    pub fn new(rule: SettleRule) -> Self {
        Self { _rule: rule }
    }

    pub fn observe(&mut self, _elapsed: Duration, _thumbnail: &[u8]) -> bool {
        false
    }
}

pub fn settle_outcome(_before: &[u8], _after: &[u8]) -> Settle {
    Settle::Unchanged { changed_ratio: 0.0 }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn solid_rgb(w: usize, h: usize, v: u8) -> Vec<u8> {
        vec![v; w * h * 3]
    }

    #[test]
    fn thumbnail_computes_64x40_brightness_map() {
        let img = solid_rgb(128, 80, 100);
        let thumb = thumbnail(
            &img,
            PixelLayout {
                width: 128,
                height: 80,
                bytes_per_row: 128 * 3,
                bytes_per_pixel: 3,
            },
        );
        assert_eq!(thumb.len(), THUMBNAIL_COLUMNS * THUMBNAIL_ROWS);
        assert!(thumb.iter().all(|&b| b == 100));
    }

    #[test]
    fn small_caret_change_stays_unchanged_large_change_triggers() {
        let before = vec![100u8; THUMBNAIL_COLUMNS * THUMBNAIL_ROWS];
        let mut tiny = before.clone();
        tiny[0] = 200; // 1/2560 = 0.04% < 1.5%
        assert!(!has_changed(&before, &tiny));
        assert!(!is_same_screen(&before, &tiny));
        assert!(matches!(
            settle_outcome(&before, &tiny),
            Settle::Unchanged { .. }
        ));

        let mut large = before.clone();
        for cell in large.iter_mut().take(100) {
            *cell = 200; // 100/2560 = 3.9% > 1.5%
        }
        assert!(has_changed(&before, &large));
        assert!(changed_ratio(&before, &large) > 0.03);
        assert!(matches!(
            settle_outcome(&before, &large),
            Settle::Changed { .. }
        ));
    }

    #[test]
    fn settler_waits_for_at_least_and_still_for_and_caps_at_most() {
        let rule = SettleRule {
            at_least: Duration::from_millis(250),
            still_for: Duration::from_millis(200),
            at_most: Duration::from_millis(1200),
        };
        let mut s = Settler::new(rule);
        let a = vec![50u8; THUMBNAIL_COLUMNS * THUMBNAIL_ROWS];
        let b = vec![150u8; THUMBNAIL_COLUMNS * THUMBNAIL_ROWS];
        assert!(!s.observe(Duration::ZERO, &a));
        assert!(!s.observe(Duration::from_millis(100), &a));
        assert!(!s.observe(Duration::from_millis(240), &a));
        assert!(s.observe(Duration::from_millis(260), &a));

        let mut s2 = Settler::new(rule);
        assert!(!s2.observe(Duration::ZERO, &a));
        assert!(!s2.observe(Duration::from_millis(300), &b));
        assert!(!s2.observe(Duration::from_millis(450), &b));
        assert!(s2.observe(Duration::from_millis(500), &b));

        let mut s3 = Settler::new(rule);
        assert!(!s3.observe(Duration::ZERO, &a));
        assert!(s3.observe(Duration::from_millis(1200), &b));
    }
}
