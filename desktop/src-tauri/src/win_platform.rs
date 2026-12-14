//! Windows-specific platform helpers isolated behind `#[allow(unsafe_code)]`.

/// Windows `QUERY_USER_NOTIFICATION_STATE` values that indicate a fullscreen
/// foreground application, game, or presentation is active:
/// - `2`: `QUNS_BUSY`
/// - `3`: `QUNS_RUNNING_D3D_FULL_SCREEN`
/// - `4`: `QUNS_PRESENTATION_MODE`
pub fn is_fullscreen_from_quns(quns: i32) -> bool {
    matches!(quns, 2..=4)
}

#[cfg(windows)]
#[link(name = "shell32")]
extern "system" {
    fn SHQueryUserNotificationState(pquns: *mut i32) -> i32;
}

/// Returns `true` when the active Windows foreground window is running in
/// fullscreen/presentation mode (`QUNS_BUSY` / `QUNS_RUNNING_D3D_FULL_SCREEN` /
/// `QUNS_PRESENTATION_MODE`). Returns `false` if the Win32 call fails or on
/// non-Windows platforms.
pub fn is_foreground_fullscreen() -> bool {
    #[cfg(windows)]
    {
        let mut quns: i32 = 0;
        // SAFETY: `SHQueryUserNotificationState` takes a valid, aligned out-pointer
        // to an `i32` (`QUERY_USER_NOTIFICATION_STATE`) and writes to it when
        // returning a non-negative `HRESULT`.
        let hr = unsafe { SHQueryUserNotificationState(&mut quns as *mut i32) };
        hr >= 0 && is_fullscreen_from_quns(quns)
    }
    #[cfg(not(windows))]
    {
        false
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn is_fullscreen_from_quns_matches_busy_d3d_and_presentation_only() {
        assert!(!is_fullscreen_from_quns(-1));
        assert!(!is_fullscreen_from_quns(0));
        assert!(!is_fullscreen_from_quns(1)); // QUNS_NOT_PRESENT
        assert!(is_fullscreen_from_quns(2)); // QUNS_BUSY
        assert!(is_fullscreen_from_quns(3)); // QUNS_RUNNING_D3D_FULL_SCREEN
        assert!(is_fullscreen_from_quns(4)); // QUNS_PRESENTATION_MODE
        assert!(!is_fullscreen_from_quns(5)); // QUNS_ACCEPTS_NOTIFICATIONS
        assert!(!is_fullscreen_from_quns(6)); // QUNS_QUIET_TIME
        assert!(!is_fullscreen_from_quns(7)); // QUNS_APP
        assert!(!is_fullscreen_from_quns(99));
    }
}
