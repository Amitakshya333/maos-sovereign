// Copyright (c) 2026 The OpenSkyDrive contributors
// Licensed under the MIT License (see LICENSE-MIT in upstream repository).
// ported from OpenSkyDrive/openskydrive@89050aa5878e8e5ff7879b233f4b4928f24fa69e:crates/osd-capture/src/lib.rs

//! Thumbnail-based visual change detection and settle loop for MAOS Dive.

use crate::types::Settle;
use std::time::Duration;

/// Columns in a frame's coarse brightness thumbnail.
pub const THUMBNAIL_COLUMNS: usize = 64;
/// Rows in a frame's coarse brightness thumbnail.
pub const THUMBNAIL_ROWS: usize = 40;
/// Minimum cell brightness delta (0..=255) counted as a change.
pub const CELL_THRESHOLD: u8 = 16;
/// Fraction of thumbnail cells that must move to count as a visual change.
/// Filters out blinking carets and ticking clocks while catching dialogs/nav.
pub const CHANGED_SHARE: f64 = 0.015;

/// Layout of raw packed pixel rows.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PixelLayout {
    pub width: usize,
    pub height: usize,
    pub bytes_per_row: usize,
    pub bytes_per_pixel: usize,
}

/// Waiting rule for deciding when the screen has come to rest after an act.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SettleRule {
    /// Never report settled sooner than this (lets the target start reacting).
    pub at_least: Duration,
    /// Require the screen to stay unchanged for this duration before settling.
    pub still_for: Duration,
    /// Hard cap so continuous animations or video never block forever.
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

/// Pixel index of one sample inside `cell` without overflowing `usize`.
fn sample_coord(cell: usize, step: usize, size: usize, cells: usize) -> usize {
    ((cell * 6 + 1 + step * 2) as u128 * size as u128 / (cells * 6) as u128) as usize
}

/// Build a `THUMBNAIL_COLUMNS x THUMBNAIL_ROWS` brightness map from packed pixels.
/// Returns an empty vector if the layout does not fit `pixels`.
pub fn thumbnail(pixels: &[u8], layout: PixelLayout) -> Vec<u8> {
    let PixelLayout {
        width,
        height,
        bytes_per_row,
        bytes_per_pixel,
    } = layout;
    let Some(row_bytes) = width.checked_mul(bytes_per_pixel) else {
        return Vec::new();
    };
    let Some(required) = height
        .checked_sub(1)
        .and_then(|rows| bytes_per_row.checked_mul(rows))
        .and_then(|prior| prior.checked_add(row_bytes))
    else {
        return Vec::new();
    };
    if width < THUMBNAIL_COLUMNS
        || height < THUMBNAIL_ROWS
        || bytes_per_pixel == 0
        || bytes_per_row < row_bytes
        || pixels.len() < required
    {
        return Vec::new();
    }
    let colour_bytes = bytes_per_pixel.min(3);
    let mut cells = Vec::with_capacity(THUMBNAIL_COLUMNS * THUMBNAIL_ROWS);
    for row in 0..THUMBNAIL_ROWS {
        for column in 0..THUMBNAIL_COLUMNS {
            let mut total = 0_usize;
            for step_y in 0..3 {
                for step_x in 0..3 {
                    let x = sample_coord(column, step_x, width, THUMBNAIL_COLUMNS);
                    let y = sample_coord(row, step_y, height, THUMBNAIL_ROWS);
                    let start = y * bytes_per_row + x * bytes_per_pixel;
                    let pixel = &pixels[start..start + colour_bytes];
                    total += pixel
                        .iter()
                        .map(|sample| usize::from(*sample))
                        .sum::<usize>()
                        / colour_bytes;
                }
            }
            cells.push((total / 9) as u8);
        }
    }
    cells
}

/// Convenience helper to compute a thumbnail from an encoded JPEG frame.
pub fn thumbnail_from_jpeg(jpeg: &[u8]) -> Vec<u8> {
    let Ok(img) = image::load_from_memory(jpeg) else {
        return Vec::new();
    };
    let rgb = img.to_rgb8();
    let (w, h) = rgb.dimensions();
    thumbnail(
        rgb.as_raw(),
        PixelLayout {
            width: w as usize,
            height: h as usize,
            bytes_per_row: (w as usize) * 3,
            bytes_per_pixel: 3,
        },
    )
}

/// Fraction of thumbnail cells that changed by more than [`CELL_THRESHOLD`].
/// Returns `1.0` when either thumbnail is empty or sizes differ.
pub fn changed_ratio(before: &[u8], after: &[u8]) -> f32 {
    if before.is_empty() || before.len() != after.len() {
        return 1.0;
    }
    let changed = before
        .iter()
        .zip(after)
        .filter(|(old, new)| old.abs_diff(**new) > CELL_THRESHOLD)
        .count();
    (changed as f64 / before.len() as f64) as f32
}

/// True when two thumbnails differ enough to count the screen as changed.
pub fn has_changed(before: &[u8], after: &[u8]) -> bool {
    if before.is_empty() || before.len() != after.len() {
        return true;
    }
    f64::from(changed_ratio(before, after)) >= CHANGED_SHARE
}

/// Strict equality: no cell moved beyond [`CELL_THRESHOLD`].
pub fn is_same_screen(before: &[u8], after: &[u8]) -> bool {
    !before.is_empty()
        && before.len() == after.len()
        && before
            .iter()
            .zip(after)
            .all(|(old, new)| old.abs_diff(*new) <= CELL_THRESHOLD)
}

/// Converts two thumbnails into the frozen [`Settle`] contract type.
pub fn settle_outcome(before: &[u8], after: &[u8]) -> Settle {
    let ratio = changed_ratio(before, after);
    if has_changed(before, after) {
        Settle::Changed {
            changed_ratio: ratio,
        }
    } else {
        Settle::Unchanged {
            changed_ratio: ratio,
        }
    }
}

/// Tracks sequential thumbnails to decide when the screen has settled.
#[derive(Debug)]
pub struct Settler {
    rule: SettleRule,
    previous: Vec<u8>,
    still_since: Duration,
}

impl Settler {
    pub fn new(rule: SettleRule) -> Self {
        Self {
            rule,
            previous: Vec::new(),
            still_since: Duration::ZERO,
        }
    }

    /// Feed a thumbnail captured at `elapsed` after an action.
    /// Returns `true` when settled or when `rule.at_most` has elapsed.
    pub fn observe(&mut self, elapsed: Duration, thumb: &[u8]) -> bool {
        if has_changed(&self.previous, thumb) {
            self.still_since = elapsed;
            self.previous.clear();
            self.previous.extend_from_slice(thumb);
        }
        if elapsed >= self.rule.at_most {
            return true;
        }
        elapsed >= self.rule.at_least
            && elapsed.saturating_sub(self.still_since) >= self.rule.still_for
    }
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

    #[test]
    fn empty_or_mismatched_thumbnails_count_as_changed() {
        let a = vec![10u8; 16];
        let b = vec![10u8; 32];
        assert!(has_changed(&[], &a));
        assert!(has_changed(&a, &b));
        assert!(!is_same_screen(&[], &[]));
        assert!(!is_same_screen(&a, &b));
        assert_eq!(changed_ratio(&a, &b), 1.0);
    }
}
