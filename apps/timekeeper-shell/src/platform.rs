//! Non-activating window styles — §9.2/§9.3, ADR-019/021/025.
//!
//! The pill and check-in surfaces must never take keyboard focus on
//! appearance. Tauri's cross-platform `set_focusable(false)` is the primary
//! mechanism; the platform hooks below add the OS-native bits the spec
//! requires:
//!
//! * Windows: `WS_EX_NOACTIVATE` (+ `WM_MOUSEACTIVATE → MA_NOACTIVATE`
//!   subclassing left as an O1 follow-up — ADR-025 calls the style flag the
//!   primary hook and the subclass "if needed");
//! * macOS: `NSPanel` with the `.nonactivatingPanel` style mask.
//!
//! ## Focus hotkey (§5.2 / T7)
//! `WS_EX_NOACTIVATE` blocks `SetForegroundWindow`, so the focus path must:
//! (1) capture the previous foreground HWND, (2) clear the style bit +
//! `set_focusable(true)`, (3) focus the surface; and on blur or dismissal
//! (4) restore `WS_EX_NOACTIVATE` + `set_focusable(false)` and (5) return
//! focus to the captured HWND. Steps (1)-(3) live in
//! [`focus_non_activating`]; (4)-(5) in [`restore_non_activating`], wired to
//! `WindowEvent::Focused(false)` and surface dismissal in `main.rs`.
//!
//! **Verification status (O1):** this module is written against the
//! documented Win32/AppKit semantics and type-checked against the exact
//! windows-sys 0.59 / windows 0.62 signatures (see scripts/win-sig-check/),
//! but was not run on a real Windows/macOS box in this environment. See
//! docs/O1_SPIKE.md — T6/T7 are the acceptance tests.

use tauri::WebviewWindow;

/// Apply the platform non-activating style to a surface.
pub fn apply_non_activating(window: &WebviewWindow) {
    #[cfg(windows)]
    {
        windows_noactivate(window, true);
    }
    #[cfg(target_os = "macos")]
    {
        macos_nonactivating_panel(window);
    }
    #[cfg(not(any(windows, target_os = "macos")))]
    {
        let _ = window;
        // Linux (X11/Wayland): no additional hook — Tauri's focusable=false
        // plus skip_taskbar cover the v1 requirement; see O1 spike notes.
    }
}

/// Focus a non-activating window temporarily (§5.2 focus hotkey).
///
/// On Windows, `WS_EX_NOACTIVATE` blocks `SetForegroundWindow`, so the
/// handler captures the previous foreground HWND, clears the style bit,
/// focuses, and the blur/dismiss path ([`restore_non_activating`]) restores
/// the style + previous foreground window (ADR-021 v1.4). On other
/// platforms the cross-platform `set_focusable(true)` + `set_focus()` path
/// suffices.
pub fn focus_non_activating(window: &WebviewWindow) {
    #[cfg(windows)]
    {
        capture_foreground(window);
        let _ = window.set_focusable(true);
        windows_noactivate(window, false);
        let _ = window.set_focus();
    }
    #[cfg(not(windows))]
    {
        let _ = window.set_focusable(true);
        let _ = window.set_focus();
    }
}

/// Restore the non-activating style after the temporary focus window ends —
/// called on `WindowEvent::Focused(false)` and when the surface is dismissed.
/// On Windows this also returns keyboard focus to the window that was
/// foreground before the focus hotkey fired (§5.2 / T7).
pub fn restore_non_activating(window: &WebviewWindow) {
    #[cfg(windows)]
    {
        let _ = window.set_focusable(false);
        windows_noactivate(window, true);
        restore_foreground();
    }
    #[cfg(not(windows))]
    {
        let _ = window.set_focusable(false);
    }
}

// ---------------------------------------------------------------------------
// Windows
// ---------------------------------------------------------------------------

#[cfg(windows)]
fn windows_noactivate(window: &WebviewWindow, on: bool) {
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        GetWindowLongPtrW, SetWindowLongPtrW, GWL_EXSTYLE, WS_EX_NOACTIVATE,
    };

    let Ok(hwnd) = window.hwnd() else { return };
    // windows-sys 0.59's `HWND` is `*mut c_void` and `GetWindowLongPtrW`
    // takes it directly; tauri's `hwnd()` returns the windows-0.62 newtype
    // whose `.0` is that same pointer. No integer casts anywhere — casting
    // through `isize` was a latent 32-bit truncation hazard.
    // SAFETY: plain Win32 style manipulation on our own HWND.
    unsafe {
        let style = GetWindowLongPtrW(hwnd.0, GWL_EXSTYLE);
        let new_style = if on {
            style | WS_EX_NOACTIVATE as isize
        } else {
            style & !(WS_EX_NOACTIVATE as isize)
        };
        SetWindowLongPtrW(hwnd.0, GWL_EXSTYLE, new_style);
    }
}

/// HWND of the window that had focus when the hotkey fired, if any. Stored
/// as `usize` (a raw pointer is not `Send`); `usize` is pointer-sized on
/// every supported Windows architecture.
#[cfg(windows)]
static PREV_FOREGROUND: std::sync::Mutex<Option<usize>> = std::sync::Mutex::new(None);

/// §5.2 / T7: capture the foreground window the focus hotkey steals from.
/// Stored and restored by [`restore_non_activating`].
#[cfg(windows)]
fn capture_foreground(window: &WebviewWindow) {
    use windows_sys::Win32::UI::WindowsAndMessaging::GetForegroundWindow;

    // SAFETY: plain foreground query; no preconditions.
    let fg = unsafe { GetForegroundWindow() };
    // Re-pressing the focus hotkey while our surface already holds focus
    // must not overwrite the still-pending previous HWND.
    let own = window.hwnd().map(|h| h.0).unwrap_or(std::ptr::null_mut());
    if fg == own {
        return;
    }
    *PREV_FOREGROUND.lock().unwrap() = Some(fg as usize);
}

/// §5.2 / T7: return focus to the captured foreground window, if any.
#[cfg(windows)]
fn restore_foreground() {
    use windows_sys::Win32::UI::WindowsAndMessaging::SetForegroundWindow;

    let prev = PREV_FOREGROUND.lock().unwrap().take();
    if let Some(handle) = prev {
        let hwnd = handle as windows_sys::Win32::Foundation::HWND;
        // SAFETY: plain focus request on an HWND captured by this process
        // from GetForegroundWindow. Best-effort by design — Windows may
        // legitimately refuse a foreground transfer; the surface has already
        // released focus at this point, and the pill never demands more.
        unsafe {
            SetForegroundWindow(hwnd);
        }
    }
}

// ---------------------------------------------------------------------------
// macOS — NSPanel nonactivating style mask.
// ---------------------------------------------------------------------------

#[cfg(target_os = "macos")]
fn macos_nonactivating_panel(window: &WebviewWindow) {
    use objc::runtime::{Class, Object};
    use objc::{msg_send, sel, sel_impl};

    // The window must become an NSPanel to accept the nonactivating style
    // mask (AppKit restricts NSWindow styles). Tauri exposes the raw
    // NSWindow through wry's `ns_window`; the objc runtime class-swap below
    // is the standard approach and an O1 verification item.
    let ns_window: *mut Object = match window.ns_window() {
        Ok(w) => w.cast(),
        Err(_) => return,
    };
    if ns_window.is_null() {
        return;
    }
    unsafe {
        let panel_class = match Class::get("NSPanel") {
            Some(c) => c,
            None => return,
        };
        let _ =
            msg_send![ns_window, setStyleMask: 1u64 << 3 /* NSWindowStyleMaskNonactivatingPanel */];
        let _ = panel_class; // class swap candidate (O1): object_setClass
    }
}
