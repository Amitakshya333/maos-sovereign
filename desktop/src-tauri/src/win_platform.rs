#![allow(unsafe_code)]

//! Windows-specific platform helpers; unsafe Win32/COM code stays in this module.

/// Windows `QUERY_USER_NOTIFICATION_STATE` values that indicate a genuine
/// fullscreen game or presentation is active:
/// - `3`: `QUNS_RUNNING_D3D_FULL_SCREEN`
/// - `4`: `QUNS_PRESENTATION_MODE`
///
/// Deliberately excludes `2` (`QUNS_BUSY`): Windows reports `QUNS_BUSY` for
/// Snipping Tool (`Win+Shift+S`), overlay windows, and maximized borderless
/// apps, which caused the Notch to vanish during screenshots and overlays.
pub fn is_fullscreen_from_quns(quns: i32) -> bool {
    matches!(quns, 3..=4)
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

fn idle_elapsed_ms(now_ms: u64, last_input_tick: u32) -> u64 {
    (now_ms as u32).wrapping_sub(last_input_tick) as u64
}

#[cfg(any(windows, test))]
struct ClipboardGuard<F: FnOnce()>(Option<F>);

#[cfg(any(windows, test))]
impl<F: FnOnce()> ClipboardGuard<F> {
    fn new(close: F) -> Self {
        Self(Some(close))
    }
}

#[cfg(any(windows, test))]
impl<F: FnOnce()> Drop for ClipboardGuard<F> {
    fn drop(&mut self) {
        if let Some(close) = self.0.take() {
            close();
        }
    }
}

#[cfg(any(windows, test))]
fn with_clipboard_guard<T, F: FnOnce() -> T, C: FnOnce()>(close: C, read: F) -> T {
    let _guard = ClipboardGuard::new(close);
    read()
}

/// Window-style bits that draw a Win32 caption (`N`, `_`, `[]`, `X`) behind a
/// frameless surface: WS_CAPTION (0x00C00000) | WS_THICKFRAME (0x00040000) |
/// WS_MINIMIZEBOX (0x00020000) | WS_MAXIMIZEBOX (0x00010000) | WS_SYSMENU
/// (0x00080000).
const FRAMELESS_CAPTION_BITS: u32 = 0x00CF_0000;

/// Returns `style` with all caption/chrome bits cleared so a frameless window
/// never paints caption buttons behind the WebView. Visibility, clip and all
/// other bits pass through untouched (`style & !0x00CF_0000`).
fn strip_frameless_caption_style(style: u32) -> u32 {
    style & !FRAMELESS_CAPTION_BITS
}

#[cfg(windows)]
#[repr(C)]
struct LastInputInfo {
    cb_size: u32,
    dw_time: u32,
}

#[cfg(windows)]
#[link(name = "user32")]
extern "system" {
    fn GetLastInputInfo(info: *mut LastInputInfo) -> i32;
    fn OpenClipboard(hwnd: isize) -> i32;
    fn CloseClipboard() -> i32;
    fn GetClipboardData(format: u32) -> isize;
    fn SetWindowRgn(hwnd: isize, region: isize, redraw: i32) -> i32;
    fn SystemParametersInfoW(action: u32, param: u32, data: *mut u8, flags: u32) -> i32;
    fn GetWindowLongW(hwnd: isize, index: i32) -> i32;
    fn SetWindowLongW(hwnd: isize, index: i32, style: i32) -> i32;
    fn ReleaseCapture() -> i32;
    fn SetWindowPos(
        hwnd: isize,
        insert_after: isize,
        x: i32,
        y: i32,
        width: i32,
        height: i32,
        flags: u32,
    ) -> i32;
}

#[cfg(windows)]
#[link(name = "kernel32")]
extern "system" {
    fn GetTickCount64() -> u64;
    fn GlobalSize(memory: isize) -> usize;
    fn GlobalLock(memory: isize) -> *mut std::ffi::c_void;
    fn GlobalUnlock(memory: isize) -> i32;
}

#[cfg(windows)]
#[link(name = "gdi32")]
extern "system" {
    fn CreateRoundRectRgn(
        left: i32,
        top: i32,
        right: i32,
        bottom: i32,
        width: i32,
        height: i32,
    ) -> isize;
    fn DeleteObject(object: isize) -> i32;
}

#[cfg(windows)]
#[link(name = "advapi32")]
extern "system" {
    fn RegOpenKeyExW(
        key: isize,
        sub_key: *const u16,
        options: u32,
        desired_access: u32,
        result: *mut isize,
    ) -> i32;
    fn RegQueryValueExW(
        key: isize,
        value_name: *const u16,
        reserved: *mut u32,
        value_type: *mut u32,
        data: *mut u8,
        data_len: *mut u32,
    ) -> i32;
    fn RegCloseKey(key: isize) -> i32;
}

/// Idle time since the last keyboard or mouse input, in milliseconds.
pub fn user_idle_ms() -> u64 {
    #[cfg(windows)]
    {
        let mut info = LastInputInfo {
            cb_size: std::mem::size_of::<LastInputInfo>() as u32,
            dw_time: 0,
        };
        // SAFETY: `info` is a live, correctly sized LASTINPUTINFO out-structure.
        if unsafe { GetLastInputInfo(&mut info) } == 0 {
            return 0;
        }
        // SAFETY: GetTickCount64 has no pointer arguments or preconditions.
        idle_elapsed_ms(unsafe { GetTickCount64() }, info.dw_time)
    }
    #[cfg(not(windows))]
    {
        0
    }
}

#[cfg(windows)]
struct GlobalLockGuard(isize);

#[cfg(windows)]
impl Drop for GlobalLockGuard {
    fn drop(&mut self) {
        // SAFETY: this guard is created only after GlobalLock succeeds for this handle.
        unsafe { GlobalUnlock(self.0) };
    }
}

/// Read CF_UNICODETEXT once; clipboard contents are neither logged nor persisted.
pub fn read_clipboard_text() -> Option<String> {
    #[cfg(windows)]
    {
        // SAFETY: OpenClipboard accepts a null owner window and acquires the process clipboard lock.
        if unsafe { OpenClipboard(0) } == 0 {
            return None;
        }
        with_clipboard_guard(
            || {
                // SAFETY: OpenClipboard succeeded in this scope; CloseClipboard releases that lock.
                unsafe { CloseClipboard() };
            },
            || {
                const CF_UNICODETEXT: u32 = 13;
                const MAX_CHARS: usize = 20_000;
                // SAFETY: the clipboard is open; this requests only Unicode text.
                let handle = unsafe { GetClipboardData(CF_UNICODETEXT) };
                if handle == 0 {
                    return None;
                }
                // SAFETY: handle is the HGLOBAL returned for CF_UNICODETEXT.
                let available_units = unsafe { GlobalSize(handle) } / std::mem::size_of::<u16>();
                if available_units == 0 {
                    return None;
                }
                // SAFETY: handle is a valid movable global-memory handle from GetClipboardData.
                let raw = unsafe { GlobalLock(handle) }.cast::<u16>();
                if raw.is_null() {
                    return None;
                }
                let _lock = GlobalLockGuard(handle);
                let unit_count = available_units.min(MAX_CHARS.saturating_mul(2));
                // SAFETY: GlobalSize bounds this slice; unit_count is no larger than that allocation.
                let units = unsafe { std::slice::from_raw_parts(raw, unit_count) };
                let end = units
                    .iter()
                    .position(|unit| *unit == 0)
                    .unwrap_or(units.len());
                let text_units = &units[..end];
                let mut decoded = String::from_utf16(text_units).ok()?;
                if decoded.chars().count() > MAX_CHARS {
                    decoded = decoded.chars().take(MAX_CHARS).collect();
                }
                Some(decoded)
            },
        )
    }
    #[cfg(not(windows))]
    {
        None
    }
}

#[repr(C)]
#[cfg(windows)]
struct HighContrastW {
    cb_size: u32,
    flags: u32,
    default_scheme: *mut u16,
}

#[cfg(windows)]
fn registry_transparency_enabled() -> bool {
    const HKEY_CURRENT_USER: isize = 0x8000_0001u32 as isize;
    const KEY_QUERY_VALUE: u32 = 0x0001;
    const REG_DWORD: u32 = 4;
    let sub_key: Vec<u16> = "Software\\Microsoft\\Windows\\CurrentVersion\\Themes\\Personalize\0"
        .encode_utf16()
        .collect();
    let value_name: Vec<u16> = "EnableTransparency\0".encode_utf16().collect();
    let mut key = 0;
    // SAFETY: both wide strings are nul-terminated and `key` is a valid output slot.
    if unsafe {
        RegOpenKeyExW(
            HKEY_CURRENT_USER,
            sub_key.as_ptr(),
            0,
            KEY_QUERY_VALUE,
            &mut key,
        )
    } != 0
    {
        return false;
    }
    let mut value = 0u32;
    let mut value_type = 0u32;
    let mut value_len = std::mem::size_of::<u32>() as u32;
    // SAFETY: key is open and value/value_type/value_len are valid output buffers.
    let result = unsafe {
        RegQueryValueExW(
            key,
            value_name.as_ptr(),
            std::ptr::null_mut(),
            &mut value_type,
            (&mut value as *mut u32).cast::<u8>(),
            &mut value_len,
        )
    };
    // SAFETY: key was returned open by RegOpenKeyExW.
    unsafe { RegCloseKey(key) };
    result == 0 && value_type == REG_DWORD && value_len == 4 && value != 0
}

/// Whether Windows transparency is enabled and high contrast is off.
pub fn is_transparency_enabled() -> bool {
    #[cfg(windows)]
    {
        const SPI_GETHIGHCONTRAST: u32 = 0x0042;
        const HCF_HIGHCONTRASTON: u32 = 0x0000_0001;
        let mut high_contrast = HighContrastW {
            cb_size: std::mem::size_of::<HighContrastW>() as u32,
            flags: 0,
            default_scheme: std::ptr::null_mut(),
        };
        // SAFETY: high_contrast is the correctly sized HIGHCONTRASTW out-structure.
        let ok = unsafe {
            SystemParametersInfoW(
                SPI_GETHIGHCONTRAST,
                high_contrast.cb_size,
                (&mut high_contrast as *mut HighContrastW).cast::<u8>(),
                0,
            )
        };
        ok != 0 && high_contrast.flags & HCF_HIGHCONTRASTON == 0 && registry_transparency_enabled()
    }
    #[cfg(not(windows))]
    {
        false
    }
}

#[cfg(any(windows, test))]
const ACCENT_ENABLE_ACRYLICBLURBEHIND: u32 = 4;
#[cfg(any(windows, test))]
const ACCENT_FLAGS_ACRYLIC: u32 = 2;
#[cfg(any(windows, test))]
const ACCENT_GRADIENT_COLOR: u32 = 0xB80A0A0C;

#[cfg(any(windows, test))]
#[repr(C)]
struct AccentPolicy {
    state: u32,
    flags: u32,
    gradient_color: u32,
    animation_id: u32,
}

#[cfg(any(windows, test))]
fn acrylic_policy() -> AccentPolicy {
    AccentPolicy {
        state: ACCENT_ENABLE_ACRYLICBLURBEHIND,
        flags: ACCENT_FLAGS_ACRYLIC,
        gradient_color: ACCENT_GRADIENT_COLOR,
        animation_id: 0,
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NotchBackdropMode {
    Acrylic,
    Solid,
}

#[cfg(any(windows, test))]
fn select_notch_backdrop_mode(
    transparency_enabled: bool,
    acrylic_opt_in: bool,
    attribute_available: bool,
    acrylic_succeeded: bool,
) -> NotchBackdropMode {
    if transparency_enabled && acrylic_opt_in && attribute_available && acrylic_succeeded {
        NotchBackdropMode::Acrylic
    } else {
        NotchBackdropMode::Solid
    }
}

#[cfg(windows)]
#[repr(C)]
struct WindowCompositionAttribData {
    attribute: i32,
    data: *mut std::ffi::c_void,
    size: usize,
}

#[cfg(windows)]
type SetWindowCompositionAttributeFn =
    unsafe extern "system" fn(isize, *mut WindowCompositionAttribData) -> i32;

#[cfg(windows)]
#[link(name = "kernel32")]
extern "system" {
    fn GetModuleHandleW(module_name: *const u16) -> isize;
    fn GetProcAddress(module: isize, proc_name: *const u8) -> *mut std::ffi::c_void;
}

#[cfg(windows)]
#[link(name = "dwmapi")]
extern "system" {
    fn DwmSetWindowAttribute(
        hwnd: isize,
        attribute: u32,
        value: *const std::ffi::c_void,
        value_size: u32,
    ) -> i32;
}

#[cfg(windows)]
fn resolve_set_window_composition_attribute() -> Option<SetWindowCompositionAttributeFn> {
    let user32: Vec<u16> = "user32.dll\0".encode_utf16().collect();
    // SAFETY: user32 is a valid nul-terminated module name; GetModuleHandleW does not take ownership.
    let module = unsafe { GetModuleHandleW(user32.as_ptr()) };
    if module == 0 {
        return None;
    }
    let name = b"SetWindowCompositionAttribute\0";
    // SAFETY: module is a live user32 module handle and name is a nul-terminated export name.
    let address = unsafe { GetProcAddress(module, name.as_ptr()) };
    if address.is_null() {
        return None;
    }
    // SAFETY: this export has the documented BOOL(HWND, WINDOWCOMPOSITIONATTRIBDATA*) ABI.
    Some(unsafe {
        std::mem::transmute::<*mut std::ffi::c_void, SetWindowCompositionAttributeFn>(address)
    })
}

#[cfg(windows)]
fn set_accent_policy(
    hwnd: isize,
    set_attribute: SetWindowCompositionAttributeFn,
    policy: &mut AccentPolicy,
) -> bool {
    const WCA_ACCENT_POLICY: i32 = 19;
    let mut data = WindowCompositionAttribData {
        attribute: WCA_ACCENT_POLICY,
        data: (policy as *mut AccentPolicy).cast::<std::ffi::c_void>(),
        size: std::mem::size_of::<AccentPolicy>(),
    };
    // SAFETY: hwnd is the live notch window and data points to a correctly sized policy for this call.
    unsafe { set_attribute(hwnd, &mut data) != 0 }
}

#[cfg(windows)]
fn set_dwm_u32(hwnd: isize, attribute: u32, value: u32) {
    // SAFETY: value is a valid DWORD input and remains alive for the synchronous DWM call.
    unsafe {
        DwmSetWindowAttribute(
            hwnd,
            attribute,
            (&value as *const u32).cast::<std::ffi::c_void>(),
            std::mem::size_of::<u32>() as u32,
        );
    }
}

/// Applies DWM corner/theme hints and runtime-resolved acrylic; returns solid on every failure.
pub fn apply_notch_native_backdrop(
    hwnd: isize,
    transparency_enabled: bool,
    acrylic_opt_in: bool,
) -> NotchBackdropMode {
    #[cfg(windows)]
    {
        if hwnd == 0 {
            return NotchBackdropMode::Solid;
        }
        // Strip any residual caption/chrome bits (Win11 paints N/_/[]/X behind
        // transparent WebView2 when WS_CAPTION | WS_SYSMENU | WS_MINIMIZEBOX |
        // WS_MAXIMIZEBOX linger on a frameless window).
        const GWL_STYLE: i32 = -16;
        const SWP_NOSIZE: u32 = 0x0001;
        const SWP_NOMOVE: u32 = 0x0002;
        const SWP_NOZORDER: u32 = 0x0004;
        const SWP_NOACTIVATE: u32 = 0x0010;
        const SWP_FRAMECHANGED: u32 = 0x0020;
        // SAFETY: hwnd is the live Tauri notch window (checked non-zero above);
        // GetWindowLongW with GWL_STYLE is a side-effect-free style read.
        let current = unsafe { GetWindowLongW(hwnd, GWL_STYLE) };
        let stripped = strip_frameless_caption_style(current as u32) as i32;
        if stripped != current {
            // SAFETY: same live hwnd; SetWindowLongW only clears caption/chrome
            // bits, preserving visibility, clip and all other style flags.
            unsafe { SetWindowLongW(hwnd, GWL_STYLE, stripped) };
            // SAFETY: same live hwnd; zero rect with NOZORDER/NOMOVE/NOSIZE/
            // NOACTIVATE leaves position, size, Z-order and activation
            // untouched, while FRAMECHANGED forces the non-client area to
            // recalculate without the caption buttons.
            unsafe {
                SetWindowPos(
                    hwnd,
                    0,
                    0,
                    0,
                    0,
                    0,
                    SWP_FRAMECHANGED | SWP_NOMOVE | SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE,
                )
            };
        }
        const DWMWA_USE_IMMERSIVE_DARK_MODE: u32 = 20;
        const DWMWA_WINDOW_CORNER_PREFERENCE: u32 = 33;
        const DWMWCP_DONOTROUND: u32 = 1;
        set_dwm_u32(hwnd, DWMWA_WINDOW_CORNER_PREFERENCE, DWMWCP_DONOTROUND);
        set_dwm_u32(hwnd, DWMWA_USE_IMMERSIVE_DARK_MODE, 1);

        if transparency_enabled && acrylic_opt_in {
            let attribute = resolve_set_window_composition_attribute();
            let succeeded =
                attribute.is_some_and(|set| set_accent_policy(hwnd, set, &mut acrylic_policy()));
            select_notch_backdrop_mode(true, true, attribute.is_some(), succeeded)
        } else {
            NotchBackdropMode::Solid
        }
    }
    #[cfg(not(windows))]
    {
        let _ = (hwnd, transparency_enabled, acrylic_opt_in);
        NotchBackdropMode::Solid
    }
}

/// Apply a rounded native window region using physical pixels.
/// Uses `w_px + 1` / `h_px + 1` because Win32 `CreateRoundRectRgn` treats
/// `right` and `bottom` as exclusive bounds.
pub fn apply_rounded_window_region(hwnd: isize, w_px: i32, h_px: i32, radius_px: i32) {
    #[cfg(windows)]
    {
        if hwnd == 0 || w_px <= 0 || h_px <= 0 {
            return;
        }
        let diameter = radius_px.max(0).saturating_mul(2).min(w_px.min(h_px));
        // SAFETY: CreateRoundRectRgn is called with finite, positive window dimensions.
        let region = unsafe { CreateRoundRectRgn(0, 0, w_px + 1, h_px + 1, diameter, diameter) };
        if region == 0 {
            return;
        }
        // SAFETY: hwnd is supplied by Tauri for the live notch window; successful SetWindowRgn owns region.
        if unsafe { SetWindowRgn(hwnd, region, 1) } == 0 {
            // SAFETY: failed SetWindowRgn did not take ownership of region.
            unsafe { DeleteObject(region) };
        }
    }
    #[cfg(not(windows))]
    {
        let _ = (hwnd, w_px, h_px, radius_px);
    }
}

#[cfg(windows)]
#[repr(C)]
struct Guid {
    data1: u32,
    data2: u16,
    data3: u16,
    data4: [u8; 8],
}

#[cfg(windows)]
#[repr(C)]
struct UnknownVTable {
    query_interface:
        unsafe extern "system" fn(*mut Unknown, *const Guid, *mut *mut std::ffi::c_void) -> i32,
    add_ref: unsafe extern "system" fn(*mut Unknown) -> u32,
    release: unsafe extern "system" fn(*mut Unknown) -> u32,
}

#[cfg(windows)]
#[repr(C)]
struct Unknown {
    vtable: *const UnknownVTable,
}

#[cfg(windows)]
#[link(name = "ole32")]
extern "system" {
    fn OleInitialize(reserved: *mut std::ffi::c_void) -> i32;
    fn OleUninitialize();
}

#[cfg(windows)]
#[link(name = "shell32")]
extern "system" {
    fn ILCreateFromPathW(path: *const u16) -> *mut std::ffi::c_void;
    fn ILClone(pidl: *const std::ffi::c_void) -> *mut std::ffi::c_void;
    fn ILRemoveLastID(pidl: *mut std::ffi::c_void) -> i32;
    fn ILFindLastID(pidl: *const std::ffi::c_void) -> *const std::ffi::c_void;
    fn ILFree(pidl: *mut std::ffi::c_void);
    fn SHCreateDataObject(
        folder: *const std::ffi::c_void,
        count: u32,
        children: *const *const std::ffi::c_void,
        inner: *mut std::ffi::c_void,
        iid: *const Guid,
        result: *mut *mut std::ffi::c_void,
    ) -> i32;
    fn SHDoDragDrop(
        hwnd: isize,
        data: *mut std::ffi::c_void,
        source: *mut std::ffi::c_void,
        allowed_effects: u32,
        performed_effect: *mut u32,
    ) -> i32;
}

#[cfg(windows)]
struct OleApartment;

#[cfg(windows)]
impl Drop for OleApartment {
    fn drop(&mut self) {
        // SAFETY: this guard exists only after successful OleInitialize on this same thread.
        unsafe { OleUninitialize() };
    }
}

#[cfg(windows)]
struct PidlGuard(*mut std::ffi::c_void);

#[cfg(windows)]
impl Drop for PidlGuard {
    fn drop(&mut self) {
        if !self.0.is_null() {
            // SAFETY: this guard owns a PIDL allocated by ILCreateFromPathW or ILClone.
            unsafe { ILFree(self.0) };
        }
    }
}

#[cfg(windows)]
struct DataObjectGuard(*mut Unknown);

#[cfg(windows)]
impl Drop for DataObjectGuard {
    fn drop(&mut self) {
        if !self.0.is_null() {
            // SAFETY: this guard owns the IDataObject reference returned by SHCreateDataObject.
            unsafe { ((*(*self.0).vtable).release)(self.0) };
        }
    }
}

/// Strips Windows extended-length verbatim path prefixes (`\\?\` / `\\?\UNC\`)
/// returned by `std::fs::canonicalize`, because Shell APIs such as
/// `ILCreateFromPathW` reject `\\?\` paths and return null.
#[cfg(any(windows, test))]
fn strip_verbatim_prefix(path: &std::path::Path) -> std::path::PathBuf {
    let raw = path.to_string_lossy();
    if let Some(unc) = raw.strip_prefix(r"\\?\UNC\") {
        return std::path::PathBuf::from(format!(r"\\{unc}"));
    }
    if let Some(rest) = raw.strip_prefix(r"\\?\") {
        return std::path::PathBuf::from(rest);
    }
    path.to_path_buf()
}

/// Human-readable status summary for `SHDoDragDrop` return values.
#[cfg(any(windows, test))]
fn describe_drag_result(hr: i32, performed: u32) -> &'static str {
    const DRAGDROP_S_DROP: i32 = 0x0004_0100;
    const DRAGDROP_S_CANCEL: i32 = 0x0004_0101;
    if hr == DRAGDROP_S_DROP && performed != 0 {
        "dropped"
    } else if hr == DRAGDROP_S_CANCEL {
        "cancelled"
    } else if hr >= 0 {
        "completed"
    } else {
        "failed"
    }
}

/// Runs a native OLE file drag **on the calling UI thread** (required by Win32
/// `SHDoDragDrop` so it shares the HWND's mouse input/capture queue and delivers
/// `CF_HDROP` to Desktop, File Explorer, and other apps). Call only with a
/// confined artifact path and from the window's owning UI thread.
pub fn start_artifact_file_drag(hwnd: isize, path: &std::path::Path) -> Result<String, String> {
    #[cfg(windows)]
    {
        use std::os::windows::ffi::OsStrExt;
        if hwnd == 0 || !path.is_file() {
            return Err("artifact drag requires a live window and existing file".to_owned());
        }
        let path = strip_verbatim_prefix(path);
        // SAFETY: SHDoDragDrop requires OLE initialization on this UI thread.
        // OleInitialize is ref-counted (returns S_FALSE if Tauri already initialized OLE).
        let hr = unsafe { OleInitialize(std::ptr::null_mut()) };
        if hr < 0 {
            return Err(format!("OleInitialize failed: 0x{:08X}", hr as u32));
        }
        let _apartment = OleApartment;
        let mut wide: Vec<u16> = path.as_os_str().encode_wide().collect();
        wide.push(0);
        // SAFETY: wide is a valid nul-terminated path for the duration of the call.
        let absolute = PidlGuard(unsafe { ILCreateFromPathW(wide.as_ptr()) });
        if absolute.0.is_null() {
            return Err(format!("ILCreateFromPathW failed for {}", path.display()));
        }
        // SAFETY: absolute is a live PIDL allocated above; ILClone returns an owned copy.
        let parent = PidlGuard(unsafe { ILClone(absolute.0) });
        if parent.0.is_null() {
            return Err("ILClone failed".to_owned());
        }
        // SAFETY: absolute is a valid full PIDL; the returned pointer aliases it and remains live.
        let child = unsafe { ILFindLastID(absolute.0) };
        if child.is_null() {
            return Err("artifact path has no shell item".to_owned());
        }
        // SAFETY: parent is a valid owned full PIDL and is modified in place to its parent folder.
        if unsafe { ILRemoveLastID(parent.0) } == 0 {
            return Err("artifact path has no parent folder".to_owned());
        }
        let children = [child];
        let iid = Guid {
            data1: 0x0000_010e,
            data2: 0,
            data3: 0,
            data4: [0xc0, 0, 0, 0, 0, 0, 0, 0x46],
        };
        let mut raw = std::ptr::null_mut();
        // SAFETY: parent/child PIDLs remain live, iid is IID_IDataObject, and raw is an output slot.
        let hr = unsafe {
            SHCreateDataObject(
                parent.0,
                1,
                children.as_ptr(),
                std::ptr::null_mut(),
                &iid,
                &mut raw,
            )
        };
        if hr < 0 || raw.is_null() {
            return Err(format!("SHCreateDataObject failed: 0x{:08X}", hr as u32));
        }
        let _data = DataObjectGuard(raw.cast::<Unknown>());
        // Release WebView2's implicit mouse capture on this UI thread so SHDoDragDrop
        // can run its modal OLE drag loop and track the pointer across Desktop/Explorer.
        // SAFETY: ReleaseCapture has no pointer arguments or preconditions.
        unsafe { ReleaseCapture() };
        let mut performed = 0u32;
        const DROPEFFECT_COPY: u32 = 1;
        // SAFETY: hwnd is the live Tauri notch window owned by this thread; _data owns IDataObject.
        let hr = unsafe {
            SHDoDragDrop(
                hwnd,
                raw,
                std::ptr::null_mut(),
                DROPEFFECT_COPY,
                &mut performed,
            )
        };
        let outcome = describe_drag_result(hr, performed);
        eprintln!(
            "[notch] SHDoDragDrop {outcome}: hr=0x{:08X} performed={performed} path={}",
            hr as u32,
            path.display()
        );
        if hr < 0 {
            Err(format!("SHDoDragDrop failed: 0x{:08X}", hr as u32))
        } else {
            Ok(outcome.to_owned())
        }
    }
    #[cfg(not(windows))]
    {
        let _ = (hwnd, path);
        Err("native artifact dragging is only supported on Windows".to_owned())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::Cell;
    use std::rc::Rc;

    #[test]
    fn strip_frameless_caption_style_clears_live_caption_bits() {
        // Live Notch HWND observed on Win11 Build 26300 (PID 34360):
        // GWL_STYLE = 0x14CB0000 with WS_CAPTION | WS_SYSMENU |
        // WS_MINIMIZEBOX | WS_MAXIMIZEBOX still set behind the WebView2 pill.
        assert_eq!(strip_frameless_caption_style(0x14CB_0000), 0x1400_0000);
        // Already-frameless styles are untouched (visibility + clip flags kept).
        assert_eq!(strip_frameless_caption_style(0x1400_0000), 0x1400_0000);
        assert_eq!(strip_frameless_caption_style(0x16CB_0000), 0x1600_0000);
        // Zero stays zero.
        assert_eq!(strip_frameless_caption_style(0), 0);
    }

    #[cfg(windows)]
    #[test]
    fn native_backdrop_restrips_caption_bits_after_focusable_style_resets() {
        #[link(name = "user32")]
        extern "system" {
            fn CreateWindowExW(
                ex_style: u32,
                class_name: *const u16,
                window_name: *const u16,
                style: u32,
                x: i32,
                y: i32,
                width: i32,
                height: i32,
                parent: isize,
                menu: isize,
                instance: isize,
                param: *mut std::ffi::c_void,
            ) -> isize;
            fn DestroyWindow(hwnd: isize) -> i32;
        }

        let class_name: Vec<u16> = "STATIC\0".encode_utf16().collect();
        // SAFETY: STATIC is a system window class; null handles create an offscreen hidden test window.
        let hwnd = unsafe {
            CreateWindowExW(
                0,
                class_name.as_ptr(),
                class_name.as_ptr(),
                0x00CF_0000,
                -32000,
                -32000,
                120,
                32,
                0,
                0,
                0,
                std::ptr::null_mut(),
            )
        };
        assert_ne!(hwnd, 0, "hidden static test HWND should be created");

        // SAFETY: hwnd is the live test window; emulate tao restoring its framed style on focusable=true.
        unsafe { SetWindowLongW(hwnd, -16, 0x14CB_0000u32 as i32) };
        apply_notch_native_backdrop(hwnd, false, false);
        // SAFETY: hwnd remains live and GWL_STYLE is a side-effect-free style read.
        assert_eq!(unsafe { GetWindowLongW(hwnd, -16) } as u32 & 0x00CF_0000, 0);

        // SAFETY: hwnd is the live test window; emulate tao restoring style on focusable=false.
        unsafe { SetWindowLongW(hwnd, -16, 0x14CB_0000u32 as i32) };
        apply_notch_native_backdrop(hwnd, false, false);
        // SAFETY: hwnd remains live and GWL_STYLE is a side-effect-free style read.
        assert_eq!(unsafe { GetWindowLongW(hwnd, -16) } as u32 & 0x00CF_0000, 0);

        // SAFETY: hwnd is owned by this test and is destroyed exactly once.
        assert_ne!(unsafe { DestroyWindow(hwnd) }, 0);
    }

    #[test]
    fn is_fullscreen_from_quns_matches_d3d_and_presentation_only() {
        assert!(!is_fullscreen_from_quns(-1));
        assert!(!is_fullscreen_from_quns(0));
        assert!(!is_fullscreen_from_quns(1)); // QUNS_NOT_PRESENT
        assert!(!is_fullscreen_from_quns(2)); // QUNS_BUSY (Snipping Tool / overlays / maximized apps)
        assert!(is_fullscreen_from_quns(3)); // QUNS_RUNNING_D3D_FULL_SCREEN
        assert!(is_fullscreen_from_quns(4)); // QUNS_PRESENTATION_MODE
        assert!(!is_fullscreen_from_quns(5)); // QUNS_ACCEPTS_NOTIFICATIONS
        assert!(!is_fullscreen_from_quns(6)); // QUNS_QUIET_TIME
        assert!(!is_fullscreen_from_quns(7)); // QUNS_APP
        assert!(!is_fullscreen_from_quns(99));
    }

    #[test]
    fn idle_elapsed_is_zero_at_boot_and_wrap_safe() {
        assert_eq!(idle_elapsed_ms(0, 0), 0);
        assert_eq!(idle_elapsed_ms(500, 250), 250);
        assert_eq!(idle_elapsed_ms((u32::MAX as u64) + 5, u32::MAX - 5), 10);
    }

    #[test]
    fn clipboard_guard_closes_even_when_read_returns_error() {
        let closed = Rc::new(Cell::new(false));
        let on_close = Rc::clone(&closed);
        let result: Result<(), &'static str> = with_clipboard_guard(
            move || on_close.set(true),
            || Err("GetClipboardData failed"),
        );

        assert_eq!(result, Err("GetClipboardData failed"));
        assert!(closed.get(), "CloseClipboard must run on early error");
    }

    #[test]
    fn acrylic_policy_has_win32_layout_and_expected_values() {
        let policy = acrylic_policy();
        assert_eq!(std::mem::size_of::<AccentPolicy>(), 16);
        assert_eq!(policy.state, ACCENT_ENABLE_ACRYLICBLURBEHIND);
        assert_eq!(policy.flags, 2);
        assert_eq!(policy.gradient_color, 0xB80A0A0C);
        assert_eq!(policy.animation_id, 0);
    }

    #[test]
    fn describe_drag_result_classifies_drop_cancel_and_error() {
        assert_eq!(describe_drag_result(0x0004_0100, 1), "dropped");
        assert_eq!(describe_drag_result(0x0004_0101, 0), "cancelled");
        assert_eq!(describe_drag_result(0, 0), "completed");
        assert_eq!(describe_drag_result(-2147467259, 0), "failed");
    }

    #[test]
    fn strip_verbatim_prefix_normalizes_canonical_windows_paths() {
        assert_eq!(
            strip_verbatim_prefix(std::path::Path::new(r"\\?\C:\Users\Alice\doc.docx")),
            std::path::PathBuf::from(r"C:\Users\Alice\doc.docx")
        );
        assert_eq!(
            strip_verbatim_prefix(std::path::Path::new(r"\\?\UNC\server\share\doc.docx")),
            std::path::PathBuf::from(r"\\server\share\doc.docx")
        );
        assert_eq!(
            strip_verbatim_prefix(std::path::Path::new(r"C:\Users\Alice\doc.docx")),
            std::path::PathBuf::from(r"C:\Users\Alice\doc.docx")
        );
    }

    #[cfg(windows)]
    #[test]
    fn il_create_from_path_accepts_canonical_file_after_stripping_verbatim_prefix() {
        use std::os::windows::ffi::OsStrExt;
        let tmp = std::env::temp_dir().join(format!("maos_pidl_test_{}.txt", std::process::id()));
        std::fs::write(&tmp, b"ok").unwrap();
        let canonical = std::fs::canonicalize(&tmp).unwrap();
        let clean = strip_verbatim_prefix(&canonical);
        let mut wide: Vec<u16> = clean.as_os_str().encode_wide().collect();
        wide.push(0);
        // SAFETY: wide is a valid nul-terminated path to an existing temp file.
        let pidl = PidlGuard(unsafe { ILCreateFromPathW(wide.as_ptr()) });
        let _ = std::fs::remove_file(&tmp);
        assert!(
            !pidl.0.is_null(),
            "ILCreateFromPathW must succeed for {}",
            clean.display()
        );
    }

    #[test]
    fn solid_is_default_and_acrylic_requires_explicit_opt_in_and_success() {
        assert_eq!(
            select_notch_backdrop_mode(true, false, true, true),
            NotchBackdropMode::Solid
        );
        assert_eq!(
            select_notch_backdrop_mode(true, true, true, true),
            NotchBackdropMode::Acrylic
        );
        assert_eq!(
            select_notch_backdrop_mode(false, true, true, true),
            NotchBackdropMode::Solid
        );
        assert_eq!(
            select_notch_backdrop_mode(true, true, false, false),
            NotchBackdropMode::Solid
        );
        assert_eq!(
            select_notch_backdrop_mode(true, true, true, false),
            NotchBackdropMode::Solid
        );
    }
}
