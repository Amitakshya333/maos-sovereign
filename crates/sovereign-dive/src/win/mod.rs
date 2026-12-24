//! Windows desktop observation (eyes, DV-01) and input/hooks (hands, DV-02)
//! for MAOS Dive.

pub mod actions;
pub mod capture;
pub mod desktop;
pub mod hooks;
pub mod input;
pub mod settle;
pub mod uia;

use crate::desktop::{DiveError, DiveResult};
use crate::types::{ObsId, Observation, Target};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

/// Capture a single redacted [`Observation`] for `target`, failing closed with
/// [`DiveError::UiaUnavailable`] if UIA cannot be read safely within `uia_timeout`.
pub fn observe_target(
    target: Target,
    excluded_pids: &[u32],
    max_edge: u32,
    jpeg_quality: u8,
    uia_timeout: Duration,
) -> DiveResult<Observation> {
    if uia::is_excluded_pid(target.pid, excluded_pids) {
        return Err(DiveError::MaosWindowExcluded);
    }

    // Walk UIA and capture GDI pixels concurrently to cut per-turn latency,
    // but check `raw_nodes?` FIRST so a failed or timed-out UIA walk drops
    // `raw_capture` immediately before any pixel is encoded or returned (R3).
    let (raw_nodes_res, raw_capture_res) = std::thread::scope(|s| {
        let uia_handle =
            s.spawn(|| uia::walk_target_raw(target, excluded_pids, uia_timeout));
        let cap_res = capture::capture_target_rgba(target);
        let uia_res = uia_handle
            .join()
            .unwrap_or_else(|_| Err(DiveError::UiaUnavailable("UIA walk thread panicked".into())));
        (uia_res, cap_res)
    });
    let raw_nodes = raw_nodes_res?;
    let raw_capture = raw_capture_res?;
    let (frame_w, frame_h) =
        capture::compute_frame_size(raw_capture.width, raw_capture.height, max_edge);

    let snap = uia::normalize_uia_tree(
        &raw_nodes,
        target,
        excluded_pids,
        raw_capture.physical_left,
        raw_capture.physical_top,
        raw_capture.width,
        raw_capture.height,
        frame_w,
        frame_h,
    )?;

    let encoded =
        capture::encode_rgba_frame(&raw_capture, &snap.password_rects, max_edge, jpeg_quality)?;

    let captured_at_ms = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0);

    Ok(Observation {
        obs_id: ObsId::mint(),
        target,
        captured_at_ms,
        frame_jpeg: encoded.jpeg,
        frame_width: encoded.width,
        frame_height: encoded.height,
        physical_left: raw_capture.physical_left,
        physical_top: raw_capture.physical_top,
        physical_width: raw_capture.width,
        physical_height: raw_capture.height,
        dpi_scale: raw_capture.dpi_scale,
        foreground_hwnd: raw_capture.foreground_hwnd,
        elements: snap.elements,
        password_rects_redacted: encoded.password_rects_redacted,
    })
}

#[cfg(test)]
mod win_eyes_tests {
    use super::*;
    use crate::types::Rect;
    use std::ffi::c_void;
    use std::process::{Child, Command, Stdio};
    use std::thread;
    use windows_sys::Win32::Foundation::{BOOL, HWND, LPARAM};
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        EnumWindows, GetWindowTextW, IsIconic, IsWindowVisible, SetForegroundWindow,
    };

    struct ChildGuard(Child);
    impl Drop for ChildGuard {
        fn drop(&mut self) {
            let _ = self.0.kill();
            let _ = self.0.wait();
        }
    }

    fn find_window_by_title_substr(needle: &str) -> Option<usize> {
        struct Search {
            needle: String,
            found: Option<usize>,
        }
        unsafe extern "system" fn cb(hwnd: HWND, lparam: LPARAM) -> BOOL {
            // SAFETY: lparam points to Search alive for EnumWindows.
            let s = unsafe { &mut *(lparam as *mut Search) };
            // SAFETY: Read-only window visibility and title queries.
            unsafe {
                if IsWindowVisible(hwnd) == 0 || IsIconic(hwnd) != 0 {
                    return 1;
                }
                let mut buf = [0u16; 256];
                let len = GetWindowTextW(hwnd, buf.as_mut_ptr(), buf.len() as i32);
                if len > 0 {
                    let title = String::from_utf16_lossy(&buf[..len as usize]);
                    if title.to_lowercase().contains(&s.needle) {
                        s.found = Some(hwnd as usize);
                        return 0;
                    }
                }
            }
            1
        }
        let mut search = Search {
            needle: needle.to_lowercase(),
            found: None,
        };
        // SAFETY: search outlives EnumWindows.
        unsafe {
            EnumWindows(Some(cb), (&mut search as *mut Search) as LPARAM);
        }
        search.found
    }

    fn wait_for_window(needle: &str, timeout: Duration) -> Option<usize> {
        let start = std::time::Instant::now();
        while start.elapsed() < timeout {
            if let Some(h) = find_window_by_title_substr(needle) {
                return Some(h);
            }
            thread::sleep(Duration::from_millis(150));
        }
        None
    }

    fn assert_password_interior_black(jpeg: &[u8], pw_rect_frame: Rect, label: &str) {
        let img = image::load_from_memory(jpeg).expect("valid jpeg").to_rgb8();
        let (iw, ih) = img.dimensions();
        let x0 = (pw_rect_frame.x + 6).clamp(0, iw as i32) as u32;
        let y0 = (pw_rect_frame.y + 6).clamp(0, ih as i32) as u32;
        let x1 = (pw_rect_frame.right() - 6).clamp(0, iw as i32) as u32;
        let y1 = (pw_rect_frame.bottom() - 6).clamp(0, ih as i32) as u32;
        assert!(
            x1 > x0 && y1 > y0,
            "{label}: password rect interior too small: {pw_rect_frame:?} in {iw}x{ih}"
        );
        for y in y0..y1 {
            for x in x0..x1 {
                let px = img.get_pixel(x, y);
                assert_eq!(
                    px.0,
                    [0, 0, 0],
                    "{label}: password pixel ({x},{y}) not black: {:?}",
                    px.0
                );
            }
        }
    }

    #[test]
    #[ignore = "requires interactive Windows desktop"]
    fn win_eyes_fixture_edge_and_apps() {
        // 1. Spawn dive_fixture and observe it.
        let fixture_exe = std::env::current_exe()
            .expect("current exe")
            .parent()
            .expect("deps")
            .parent()
            .expect("debug")
            .join("examples")
            .join("dive_fixture.exe");
        assert!(
            fixture_exe.exists(),
            "build dive_fixture first: cargo build -p sovereign-dive --example dive_fixture"
        );
        let _fix = ChildGuard(
            Command::new(&fixture_exe)
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .spawn()
                .expect("spawn dive_fixture"),
        );
        let hwnd = wait_for_window("MAOS Dive Fixture", Duration::from_secs(10))
            .expect("fixture window did not appear");
        // SAFETY: Best-effort bring fixture to foreground for unoccluded capture.
        unsafe {
            SetForegroundWindow(hwnd as *mut c_void);
        }
        thread::sleep(Duration::from_millis(400));

        let target = uia::target_from_hwnd(hwnd).expect("target_from_hwnd");
        let obs = observe_target(
            target,
            &[],
            capture::DEFAULT_MAX_EDGE,
            capture::DEFAULT_JPEG_QUALITY,
            uia::DEFAULT_UIA_TIMEOUT,
        )
        .expect("observe dive_fixture");

        assert_eq!(obs.frame_width % capture::FRAME_ALIGN, 0);
        assert_eq!(obs.frame_height % capture::FRAME_ALIGN, 0);
        assert!(obs.frame_width <= capture::DEFAULT_MAX_EDGE);
        assert!(obs.frame_height <= capture::DEFAULT_MAX_EDGE);
        assert!(
            obs.password_rects_redacted >= 1,
            "expected >=1 redacted password rect"
        );
        for required in ["OK", "Cancel", "Apply", "Next", "Delete all"] {
            assert!(
                obs.elements.iter().any(|e| e.name == required),
                "missing fixture control {required:?} in {:?}",
                obs.elements
                    .iter()
                    .map(|e| (&e.role, &e.name))
                    .collect::<Vec<_>>()
            );
        }
        // Password value must never leak.
        assert!(obs
            .elements
            .iter()
            .all(|e| e.value_preview.as_deref() != Some("FIXTURE_SECRET_9999")));
        // Decoded JPEG interior of every password element is RGB(0,0,0).
        for pw in obs.elements.iter().filter(|e| e.is_password) {
            assert_password_interior_black(&obs.frame_jpeg, pw.rect, "dive_fixture");
        }
        // Coordinate calibration: 20 sample points across fixture controls (cycle if <20).
        let testable: Vec<_> = obs
            .elements
            .iter()
            .filter(|e| e.rect.w >= 4 && e.rect.h >= 4)
            .collect();
        assert!(!testable.is_empty(), "no testable fixture elements");
        let mut inside = 0usize;
        for i in 0..20usize {
            let el = testable[i % testable.len()];
            let (fx, fy) = el.rect.center();
            let (px, py) = obs.frame_to_physical(fx, fy);
            let mapped = uia::map_screen_rect_to_frame(
                Rect::new(px, py, 1, 1),
                obs.physical_left,
                obs.physical_top,
                obs.physical_width,
                obs.physical_height,
                obs.frame_width,
                obs.frame_height,
            );
            if el.rect.contains(mapped.x, mapped.y) {
                inside += 1;
            }
        }
        eprintln!("win_eyes calibration: {inside}/20 inside element rect");
        assert!(inside >= 19, "coordinate calibration {inside}/20 < 19");

        // 2. Verify Notepad, Explorer, Calculator capture non-black frames (when launchable).
        for (exe, args, title_needle) in [
            ("notepad.exe", &[][..], "Notepad"),
            ("explorer.exe", &["C:\\"][..], "File Explorer"),
            ("calc.exe", &[][..], "Calculator"),
        ] {
            let before = find_window_by_title_substr(title_needle);
            let _child = if before.is_none() {
                Command::new(exe)
                    .args(args)
                    .stdout(Stdio::null())
                    .stderr(Stdio::null())
                    .spawn()
                    .ok()
                    .map(ChildGuard)
            } else {
                None
            };
            if let Some(app_hwnd) = wait_for_window(title_needle, Duration::from_secs(6)) {
                // SAFETY: Bring app forward so BitBlt sees it unoccluded.
                unsafe {
                    SetForegroundWindow(app_hwnd as *mut c_void);
                }
                thread::sleep(Duration::from_millis(700));
                if let Ok(app_target) = uia::target_from_hwnd(app_hwnd) {
                    let raw =
                        capture::capture_target_rgba(app_target).expect("capture should succeed");
                    let non_black = !capture::is_all_black_rgba(&raw.rgba);
                    eprintln!(
                        "win_eyes app {title_needle}: {}x{} non_black={non_black}",
                        raw.width, raw.height
                    );
                    assert!(non_black, "{title_needle} frame was all black");
                }
            } else {
                eprintln!("win_eyes app {title_needle}: window not found (skipped)");
            }
        }

        // 3. Edge password.html Chromium UIA check.
        let html_path = std::env::temp_dir().join("maos_dv01_password.html");
        std::fs::write(
            &html_path,
            "<!doctype html><html><title>MAOS DV01 Password</title><body><input type='password' value='EDGE_SECRET_8888' style='width:300px;height:40px;font-size:20px' aria-label='Secret Password'></body></html>",
        )
        .expect("write temp password.html");
        let url = format!("file:///{}", html_path.to_string_lossy().replace('\\', "/"));
        let edge_candidates = [
            r"C:\Program Files (x86)\Microsoft\Edge\Application\msedge.exe",
            r"C:\Program Files\Microsoft\Edge\Application\msedge.exe",
        ];
        if let Some(edge) = edge_candidates
            .iter()
            .find(|p| std::path::Path::new(p).exists())
        {
            let user_data = std::env::temp_dir().join("maos_dv01_edge_profile");
            let _edge = ChildGuard(
                Command::new(edge)
                    .arg(format!("--user-data-dir={}", user_data.display()))
                    .arg(format!("--app={url}"))
                    .arg("--window-size=640,420")
                    .stdout(Stdio::null())
                    .stderr(Stdio::null())
                    .spawn()
                    .expect("spawn msedge"),
            );
            if let Some(eh) = wait_for_window("MAOS DV01 Password", Duration::from_secs(10)) {
                // SAFETY: Focus Edge window for capture + UIA walk.
                unsafe {
                    SetForegroundWindow(eh as *mut c_void);
                }
                let et = uia::target_from_hwnd(eh).expect("edge target");
                // Bounded poll waiting for Chromium to paint and expose the password UIA node.
                let mut eobs = None;
                let mut last_err = None;
                for attempt in 0..6 {
                    match observe_target(
                        et,
                        &[],
                        capture::DEFAULT_MAX_EDGE,
                        capture::DEFAULT_JPEG_QUALITY,
                        Duration::from_secs(3),
                    ) {
                        Ok(obs) if obs.password_rects_redacted >= 1 => {
                            eobs = Some(obs);
                            break;
                        }
                        Ok(obs) => {
                            eobs = Some(obs);
                        }
                        Err(err) => {
                            last_err = Some(err);
                        }
                    }
                    if attempt < 5 {
                        thread::sleep(Duration::from_millis(500));
                    }
                }
                let eobs = eobs
                    .unwrap_or_else(|| panic!("observe edge password.html failed: {:?}", last_err));
                eprintln!(
                    "win_eyes edge: {}x{}, elements={}, redacted={}",
                    eobs.frame_width,
                    eobs.frame_height,
                    eobs.elements.len(),
                    eobs.password_rects_redacted
                );
                assert!(
                    eobs.password_rects_redacted >= 1,
                    "edge password rect not redacted"
                );
                assert!(eobs
                    .elements
                    .iter()
                    .all(|e| e.value_preview.as_deref() != Some("EDGE_SECRET_8888")));
                for pw in eobs.elements.iter().filter(|e| e.is_password) {
                    assert_password_interior_black(&eobs.frame_jpeg, pw.rect, "edge_password");
                }
            }
        }
        let _ = std::fs::remove_file(&html_path);
    }
}
