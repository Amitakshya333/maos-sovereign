// Copyright (c) 2024 Andrew Ng
// Licensed under the MIT License (see LICENSE in upstream repository).
// ported from andrewyng/openworker@5cc16c23c8dd9f196f26d341b825fac956fc9e7a:harness/examples/computer-tools/src/windows.rs
// MAOS Dive additions: password rect blackout before JPEG encode, multiple-of-28 frame sizing,
// target window crop, and per-monitor DPI metadata.

//! Windows GDI screen capture with per-monitor DPI v2, password blackout,
//! and VLM-friendly frame sizing (long edge <= 1280, both sides multiples of 28).

use crate::desktop::{DiveError, DiveResult};
use crate::types::Rect;

pub const DEFAULT_MAX_EDGE: u32 = 1280;
pub const DEFAULT_JPEG_QUALITY: u8 = 75;
pub const FRAME_ALIGN: u32 = 28;

#[derive(Debug, Clone)]
pub struct RawCapture {
    pub rgba: Vec<u8>,
    pub width: u32,
    pub height: u32,
    pub physical_left: i32,
    pub physical_top: i32,
    pub dpi_scale: f32,
    pub foreground_hwnd: usize,
}

#[derive(Debug, Clone)]
pub struct EncodedFrame {
    pub jpeg: Vec<u8>,
    pub width: u32,
    pub height: u32,
    pub thumbnail: Vec<u8>,
    pub password_rects_redacted: u32,
}

pub fn compute_frame_size(_src_w: u32, _src_h: u32, _max_edge: u32) -> (u32, u32) {
    (0, 0)
}

pub fn is_all_black_rgba(_rgba: &[u8]) -> bool {
    false
}

pub fn blackout_rects_rgba(_rgba: &mut [u8], _width: u32, _height: u32, _rects: &[Rect]) -> u32 {
    0
}

pub fn encode_rgba_frame(
    _raw: &RawCapture,
    _password_screen_rects: &[Rect],
    _max_edge: u32,
    _jpeg_quality: u8,
) -> DiveResult<EncodedFrame> {
    Err(DiveError::Internal("unimplemented".into()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn frame_size_caps_long_edge_and_aligns_to_28() {
        let cases = [
            (1920, 1080, 1280),
            (2560, 1440, 1280),
            (640, 380, 1280),
            (1080, 1920, 1280),
            (1366, 768, 1280),
            (300, 200, 1280),
        ];
        for (sw, sh, max_edge) in cases {
            let (fw, fh) = compute_frame_size(sw, sh, max_edge);
            assert!(fw >= FRAME_ALIGN && fh >= FRAME_ALIGN, "{sw}x{sh} -> {fw}x{fh}");
            assert!(fw <= max_edge && fh <= max_edge, "{sw}x{sh} -> {fw}x{fh}");
            assert_eq!(fw % FRAME_ALIGN, 0, "width {fw} not multiple of 28");
            assert_eq!(fh % FRAME_ALIGN, 0, "height {fh} not multiple of 28");
        }
    }

    #[test]
    fn all_black_capture_is_rejected() {
        let raw = RawCapture {
            rgba: vec![0u8; 280 * 280 * 4],
            width: 280,
            height: 280,
            physical_left: 0,
            physical_top: 0,
            dpi_scale: 1.0,
            foreground_hwnd: 1,
        };
        assert!(is_all_black_rgba(&raw.rgba));
        assert!(encode_rgba_frame(&raw, &[], DEFAULT_MAX_EDGE, DEFAULT_JPEG_QUALITY).is_err());
    }

    #[test]
    fn password_rect_is_blacked_out_before_jpeg_encode() {
        let w = 280u32;
        let h = 280u32;
        let mut rgba = vec![240u8; (w * h * 4) as usize];
        for p in rgba.chunks_exact_mut(4) {
            p[3] = 255;
        }
        let raw = RawCapture {
            rgba,
            width: w,
            height: h,
            physical_left: 100,
            physical_top: 50,
            dpi_scale: 1.0,
            foreground_hwnd: 1,
        };
        let pw_rect = Rect::new(140, 110, 112, 56);
        let enc = encode_rgba_frame(&raw, &[pw_rect], DEFAULT_MAX_EDGE, DEFAULT_JPEG_QUALITY)
            .expect("encode should succeed");
        assert_eq!(enc.password_rects_redacted, 1);
        assert_eq!(enc.width % FRAME_ALIGN, 0);
        assert_eq!(enc.height % FRAME_ALIGN, 0);

        let decoded = image::load_from_memory(&enc.jpeg)
            .expect("valid jpeg")
            .to_rgb8();
        // Check interior of the password rect (far from 8x8 DCT edge bleed).
        for y in 76..100 {
            for x in 56..136 {
                let px = decoded.get_pixel(x, y);
                assert_eq!(px.0, [0, 0, 0], "non-black pixel at ({x}, {y}): {:?}", px.0);
            }
        }
        // Outside password rect remains bright.
        let outside = decoded.get_pixel(10, 10);
        assert!(outside.0[0] > 200);
    }
}
