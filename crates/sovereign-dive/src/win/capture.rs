// Copyright (c) 2024 Andrew Ng
// Licensed under the MIT License (see LICENSE in upstream repository).
// ported from andrewyng/openworker@5cc16c23c8dd9f196f26d341b825fac956fc9e7a:harness/examples/computer-tools/src/windows.rs
// MAOS Dive additions: password rect blackout before JPEG encode, multiple-of-28 frame sizing,
// target window crop, and per-monitor DPI metadata.

//! Windows GDI screen capture with per-monitor DPI v2, password blackout,
//! and VLM-friendly frame sizing (long edge <= 1008, both sides multiples of 28).

use crate::desktop::{DiveError, DiveResult};
use crate::types::{Rect, Target};
use crate::win::settle::{thumbnail, PixelLayout};
use image::{imageops::FilterType, DynamicImage, ExtendedColorType, RgbaImage};
use std::mem::size_of;
use std::ptr::null_mut;
use windows_sys::Win32::Foundation::{HWND, RECT};
use windows_sys::Win32::Graphics::Dwm::{DwmGetWindowAttribute, DWMWA_EXTENDED_FRAME_BOUNDS};
use windows_sys::Win32::Graphics::Gdi::{
    BitBlt, CreateCompatibleBitmap, CreateCompatibleDC, DeleteDC, DeleteObject, GetDC, GetDIBits,
    ReleaseDC, SelectObject, BITMAPINFO, BITMAPINFOHEADER, BI_RGB, CAPTUREBLT, DIB_RGB_COLORS,
    HBITMAP, HDC, SRCCOPY,
};
use windows_sys::Win32::UI::HiDpi::{
    GetDpiForWindow, SetThreadDpiAwarenessContext, DPI_AWARENESS_CONTEXT,
    DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2,
};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    GetForegroundWindow, GetSystemMetrics, GetWindowRect, IsIconic, IsWindowVisible,
    SM_CXVIRTUALSCREEN, SM_CYVIRTUALSCREEN, SM_XVIRTUALSCREEN, SM_YVIRTUALSCREEN,
};

pub const DEFAULT_MAX_EDGE: u32 = 1008;
pub const DEFAULT_JPEG_QUALITY: u8 = 75;
pub const FRAME_ALIGN: u32 = 28;
pub const MAX_JPEG_BYTES: usize = 576_000;

/// Raw uncompressed RGBA capture of a target window or primary display.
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

/// Resized, password-redacted JPEG frame ready for `Observation`.
#[derive(Debug, Clone)]
pub struct EncodedFrame {
    pub jpeg: Vec<u8>,
    pub width: u32,
    pub height: u32,
    pub thumbnail: Vec<u8>,
    pub password_rects_redacted: u32,
}

/// RAII guard switching the current thread to per-monitor DPI awareness v2.
pub struct DpiGuard(DPI_AWARENESS_CONTEXT);

impl DpiGuard {
    pub fn per_monitor_v2() -> DiveResult<Self> {
        // SAFETY: Setting thread DPI awareness context is safe and restored on Drop.
        let prev =
            unsafe { SetThreadDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2) };
        if prev.is_null() {
            return Err(DiveError::Internal(
                "cannot establish per-monitor DPI v2 awareness context".into(),
            ));
        }
        Ok(Self(prev))
    }
}

impl Drop for DpiGuard {
    fn drop(&mut self) {
        if !self.0.is_null() {
            // SAFETY: Restores the previous context saved by `per_monitor_v2`.
            unsafe {
                SetThreadDpiAwarenessContext(self.0);
            }
        }
    }
}

struct CaptureDc {
    screen: HDC,
    memory: HDC,
    bitmap: HBITMAP,
}

impl Drop for CaptureDc {
    fn drop(&mut self) {
        // SAFETY: Releases GDI objects owned by this CaptureDc once each.
        unsafe {
            if !self.bitmap.is_null() {
                DeleteObject(self.bitmap);
            }
            if !self.memory.is_null() {
                DeleteDC(self.memory);
            }
            if !self.screen.is_null() {
                ReleaseDC(null_mut(), self.screen);
            }
        }
    }
}

/// Compute resized frame dimensions with long edge `<= max_edge` and both sides
/// exact multiples of `FRAME_ALIGN` (28), preserving aspect ratio closely.
pub fn compute_frame_size(src_w: u32, src_h: u32, max_edge: u32) -> (u32, u32) {
    let capped = max_edge.max(FRAME_ALIGN) / FRAME_ALIGN * FRAME_ALIGN;
    if src_w == 0 || src_h == 0 {
        return (FRAME_ALIGN, FRAME_ALIGN);
    }
    let long = src_w.max(src_h);
    let scale = if long > capped {
        capped as f64 / long as f64
    } else {
        1.0
    };
    let align_dim = |d: u32| -> u32 {
        let scaled = (d as f64 * scale).max(FRAME_ALIGN as f64);
        let floored = (scaled as u32 / FRAME_ALIGN) * FRAME_ALIGN;
        floored.clamp(FRAME_ALIGN, capped)
    };
    (align_dim(src_w), align_dim(src_h))
}

/// True when every pixel in an RGBA buffer has RGB == (0, 0, 0).
pub fn is_all_black_rgba(rgba: &[u8]) -> bool {
    !rgba.is_empty()
        && rgba
            .chunks_exact(4)
            .all(|p| p[0] == 0 && p[1] == 0 && p[2] == 0)
}

/// Paint `rects` (in buffer pixel coordinates) solid RGB(0, 0, 0) on an RGBA buffer.
/// Returns the number of non-empty intersecting rectangles redacted.
pub fn blackout_rects_rgba(rgba: &mut [u8], width: u32, height: u32, rects: &[Rect]) -> u32 {
    let mut count = 0u32;
    let w = width as i32;
    let h = height as i32;
    for r in rects {
        if r.w <= 0 || r.h <= 0 {
            continue;
        }
        let x0 = r.x.clamp(0, w) as usize;
        let y0 = r.y.clamp(0, h) as usize;
        let x1 = r.right().clamp(0, w) as usize;
        let y1 = r.bottom().clamp(0, h) as usize;
        if x1 <= x0 || y1 <= y0 {
            continue;
        }
        for y in y0..y1 {
            let row_start = y * width as usize * 4;
            for x in x0..x1 {
                let idx = row_start + x * 4;
                rgba[idx] = 0;
                rgba[idx + 1] = 0;
                rgba[idx + 2] = 0;
                rgba[idx + 3] = 255;
            }
        }
        count += 1;
    }
    count
}

/// Paint `rects` (in buffer pixel coordinates) solid RGB(0, 0, 0) on an RGB buffer.
fn blackout_rects_rgb(rgb: &mut [u8], width: u32, height: u32, rects: &[Rect]) {
    let w = width as i32;
    let h = height as i32;
    for r in rects {
        if r.w <= 0 || r.h <= 0 {
            continue;
        }
        let x0 = r.x.clamp(0, w) as usize;
        let y0 = r.y.clamp(0, h) as usize;
        let x1 = r.right().clamp(0, w) as usize;
        let y1 = r.bottom().clamp(0, h) as usize;
        if x1 <= x0 || y1 <= y0 {
            continue;
        }
        for y in y0..y1 {
            let row_start = y * width as usize * 3;
            for x in x0..x1 {
                let idx = row_start + x * 3;
                rgb[idx] = 0;
                rgb[idx + 1] = 0;
                rgb[idx + 2] = 0;
            }
        }
    }
}

fn map_screen_rect_to_buffer(
    sr: Rect,
    origin_x: i32,
    origin_y: i32,
    src_w: u32,
    src_h: u32,
    dst_w: u32,
    dst_h: u32,
) -> Rect {
    if src_w == 0 || src_h == 0 {
        return Rect::new(0, 0, 0, 0);
    }
    let sx = dst_w as f64 / src_w as f64;
    let sy = dst_h as f64 / src_h as f64;
    // Floor start and ceil end so no border pixel of a password field escapes redaction.
    let x0 = ((sr.x - origin_x) as f64 * sx).floor() as i32;
    let y0 = ((sr.y - origin_y) as f64 * sy).floor() as i32;
    let x1 = ((sr.right() - origin_x) as f64 * sx).ceil() as i32;
    let y1 = ((sr.bottom() - origin_y) as f64 * sy).ceil() as i32;
    Rect::new(x0, y0, (x1 - x0).max(0), (y1 - y0).max(0))
}

/// Reject all-black captures, black out password rects (both before resize to stop
/// filter bleed and again on the resized RGB buffer before JPEG encode), resize to
/// multiples of 28 with long edge `<= max_edge`, compute the settle thumbnail, and
/// encode to JPEG.
pub fn encode_rgba_frame(
    raw: &RawCapture,
    password_screen_rects: &[Rect],
    max_edge: u32,
    jpeg_quality: u8,
) -> DiveResult<EncodedFrame> {
    if raw.width == 0 || raw.height == 0 {
        return Err(DiveError::Io("capture has zero dimensions".into()));
    }
    let expected = (raw.width as usize)
        .checked_mul(raw.height as usize)
        .and_then(|px| px.checked_mul(4))
        .ok_or_else(|| DiveError::Io("capture size overflow".into()))?;
    if raw.rgba.len() != expected {
        return Err(DiveError::Io("capture buffer length mismatch".into()));
    }
    if is_all_black_rgba(&raw.rgba) {
        return Err(DiveError::Io(
            "display returned an all-black image; protected, occluded, or locked window".into(),
        ));
    }

    let mut rgba = raw.rgba.clone();
    let local_pw_src: Vec<Rect> = password_screen_rects
        .iter()
        .map(|&r| {
            let mapped = map_screen_rect_to_buffer(
                r,
                raw.physical_left,
                raw.physical_top,
                raw.width,
                raw.height,
                raw.width,
                raw.height,
            );
            // Slight padding before resize so Triangle resampling never bleeds password pixels.
            Rect::new(
                mapped.x.saturating_sub(2),
                mapped.y.saturating_sub(2),
                mapped.w.saturating_add(4),
                mapped.h.saturating_add(4),
            )
        })
        .collect();
    let redacted = blackout_rects_rgba(&mut rgba, raw.width, raw.height, &local_pw_src);

    let (fw, fh) = compute_frame_size(raw.width, raw.height, max_edge);
    let img = RgbaImage::from_raw(raw.width, raw.height, rgba)
        .ok_or_else(|| DiveError::Internal("failed to build RGBA image".into()))?;
    let mut rgb = DynamicImage::ImageRgba8(img)
        .resize_exact(fw, fh, FilterType::Triangle)
        .to_rgb8();

    // Enforce exact RGB(0,0,0) in resized frame space right before JPEG encode.
    if !password_screen_rects.is_empty() {
        let local_pw_dst: Vec<Rect> = password_screen_rects
            .iter()
            .map(|&r| {
                map_screen_rect_to_buffer(
                    r,
                    raw.physical_left,
                    raw.physical_top,
                    raw.width,
                    raw.height,
                    fw,
                    fh,
                )
            })
            .collect();
        blackout_rects_rgb(rgb.as_mut(), fw, fh, &local_pw_dst);
    }

    let thumb = thumbnail(
        rgb.as_raw(),
        PixelLayout {
            width: fw as usize,
            height: fh as usize,
            bytes_per_row: (fw as usize) * 3,
            bytes_per_pixel: 3,
        },
    );

    let mut jpeg = Vec::new();
    let quality = jpeg_quality.clamp(10, 95);
    image::codecs::jpeg::JpegEncoder::new_with_quality(&mut jpeg, quality)
        .encode(rgb.as_raw(), fw, fh, ExtendedColorType::Rgb8)
        .map_err(|e| DiveError::Io(format!("jpeg encode failed: {e}")))?;
    if jpeg.len() > MAX_JPEG_BYTES {
        // Retry once at a lower quality if a busy frame exceeded the cap.
        jpeg.clear();
        image::codecs::jpeg::JpegEncoder::new_with_quality(&mut jpeg, 55)
            .encode(rgb.as_raw(), fw, fh, ExtendedColorType::Rgb8)
            .map_err(|e| DiveError::Io(format!("jpeg encode retry failed: {e}")))?;
    }

    Ok(EncodedFrame {
        jpeg,
        width: fw,
        height: fh,
        thumbnail: thumb,
        password_rects_redacted: redacted,
    })
}

/// Read the extended frame bounds (fallback `GetWindowRect`) in physical pixels.
pub fn window_bounds(hwnd: usize) -> DiveResult<Rect> {
    let _dpi = DpiGuard::per_monitor_v2()?;
    let h = hwnd as HWND;
    if h.is_null() {
        return Err(DiveError::TargetNotFound("null window handle".into()));
    }
    // SAFETY: Caller supplies a window handle; invalid handles fail cleanly.
    unsafe {
        if IsWindowVisible(h) == 0 || IsIconic(h) != 0 {
            return Err(DiveError::TargetNotFound(
                "target window is hidden or minimized".into(),
            ));
        }
        // SAFETY: All-zero RECT is valid.
        let mut r: RECT = std::mem::zeroed();
        let hr = DwmGetWindowAttribute(
            h,
            DWMWA_EXTENDED_FRAME_BOUNDS as u32,
            (&mut r as *mut RECT).cast(),
            size_of::<RECT>() as u32,
        );
        if hr != 0 && GetWindowRect(h, &mut r) == 0 {
            return Err(DiveError::TargetNotFound(
                "could not read target window bounds".into(),
            ));
        }
        let w = r.right - r.left;
        let height = r.bottom - r.top;
        if w < 2 || height < 2 {
            return Err(DiveError::TargetNotFound(
                "target window has degenerate bounds".into(),
            ));
        }
        Ok(Rect::new(r.left, r.top, w, height))
    }
}

/// Capture the physical rectangle occupied by `target.hwnd` using GDI `BitBlt`
/// under per-monitor DPI v2 awareness, clamped to the virtual screen.
pub fn capture_target_rgba(target: Target) -> DiveResult<RawCapture> {
    let _dpi = DpiGuard::per_monitor_v2()?;
    let bounds = window_bounds(target.hwnd)?;

    // SAFETY: Read-only Win32 metric and foreground queries.
    let (vx, vy, vw, vh, fg) = unsafe {
        (
            GetSystemMetrics(SM_XVIRTUALSCREEN),
            GetSystemMetrics(SM_YVIRTUALSCREEN),
            GetSystemMetrics(SM_CXVIRTUALSCREEN),
            GetSystemMetrics(SM_CYVIRTUALSCREEN),
            GetForegroundWindow(),
        )
    };
    if vw < 2 || vh < 2 {
        return Err(DiveError::Io("virtual screen unavailable".into()));
    }

    let left = bounds.x.max(vx);
    let top = bounds.y.max(vy);
    let right = bounds.right().min(vx + vw);
    let bottom = bounds.bottom().min(vy + vh);
    let w = right - left;
    let h = bottom - top;
    if w < 2 || h < 2 || w > 8192 || h > 8192 || (w as u64 * h as u64) > 32_000_000 {
        return Err(DiveError::Io(format!(
            "target window bounds out of capture range: ({left},{top}) {w}x{h}"
        )));
    }

    // SAFETY: GetDpiForWindow is read-only; falls back to 96 DPI (1.0x).
    let dpi = unsafe { GetDpiForWindow(target.hwnd as HWND) };
    let dpi_scale = if dpi == 0 { 1.0 } else { dpi as f32 / 96.0 };

    let mut dc = CaptureDc {
        // SAFETY: Acquires virtual screen DC; released by CaptureDc::drop.
        screen: unsafe { GetDC(null_mut()) },
        memory: null_mut(),
        bitmap: null_mut(),
    };
    if dc.screen.is_null() {
        return Err(DiveError::Io("GetDC failed".into()));
    }

    // SAFETY: Standard GDI BitBlt + GetDIBits into an owned buffer.
    unsafe {
        dc.memory = CreateCompatibleDC(dc.screen);
        dc.bitmap = CreateCompatibleBitmap(dc.screen, w, h);
        if dc.memory.is_null() || dc.bitmap.is_null() {
            return Err(DiveError::Io("CreateCompatibleDC/Bitmap failed".into()));
        }
        let old = SelectObject(dc.memory, dc.bitmap);
        let ok = BitBlt(
            dc.memory,
            0,
            0,
            w,
            h,
            dc.screen,
            left,
            top,
            SRCCOPY | CAPTUREBLT,
        );
        SelectObject(dc.memory, old);
        if ok == 0 {
            return Err(DiveError::Io("BitBlt failed".into()));
        }

        // SAFETY: All-zero BITMAPINFO is valid before setting header fields.
        let mut info: BITMAPINFO = std::mem::zeroed();
        info.bmiHeader = BITMAPINFOHEADER {
            biSize: size_of::<BITMAPINFOHEADER>() as u32,
            biWidth: w,
            biHeight: -h,
            biPlanes: 1,
            biBitCount: 32,
            biCompression: BI_RGB,
            ..std::mem::zeroed()
        };
        let mut pixels = vec![0u8; (w as usize) * (h as usize) * 4];
        if GetDIBits(
            dc.memory,
            dc.bitmap,
            0,
            h as u32,
            pixels.as_mut_ptr().cast(),
            &mut info,
            DIB_RGB_COLORS,
        ) != h
        {
            return Err(DiveError::Io("GetDIBits failed".into()));
        }
        // BGRA -> RGBA with opaque alpha.
        for p in pixels.chunks_exact_mut(4) {
            p.swap(0, 2);
            p[3] = 255;
        }

        Ok(RawCapture {
            rgba: pixels,
            width: w as u32,
            height: h as u32,
            physical_left: left,
            physical_top: top,
            dpi_scale,
            foreground_hwnd: fg as usize,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn frame_size_caps_long_edge_and_aligns_to_28() {
        let cases = [
            (1920, 1080, DEFAULT_MAX_EDGE),
            (2560, 1440, DEFAULT_MAX_EDGE),
            (640, 380, DEFAULT_MAX_EDGE),
            (1080, 1920, DEFAULT_MAX_EDGE),
            (1366, 768, DEFAULT_MAX_EDGE),
            (300, 200, DEFAULT_MAX_EDGE),
            (1920, 1080, 1280),
        ];
        for (sw, sh, max_edge) in cases {
            let (fw, fh) = compute_frame_size(sw, sh, max_edge);
            assert!(
                fw >= FRAME_ALIGN && fh >= FRAME_ALIGN,
                "{sw}x{sh} -> {fw}x{fh}"
            );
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
        // Local rect inside 280x280 buffer: x=40..152, y=60..116
        let pw_rect = Rect::new(140, 110, 112, 56);
        let enc = encode_rgba_frame(&raw, &[pw_rect], DEFAULT_MAX_EDGE, DEFAULT_JPEG_QUALITY)
            .expect("encode should succeed");
        assert_eq!(enc.password_rects_redacted, 1);
        assert_eq!(enc.width, 280);
        assert_eq!(enc.height, 280);

        let decoded = image::load_from_memory(&enc.jpeg)
            .expect("valid jpeg")
            .to_rgb8();
        // Check interior of local password rect (48..144, 68..108).
        for y in 68..108 {
            for x in 48..144 {
                let px = decoded.get_pixel(x, y);
                assert_eq!(px.0, [0, 0, 0], "non-black pixel at ({x}, {y}): {:?}", px.0);
            }
        }
        // Outside password rect remains bright.
        let outside = decoded.get_pixel(10, 10);
        assert!(outside.0[0] > 200);
    }
}
