//! Minimal stand-in for the parts of `tauri::WebviewWindow` the Windows
//! paths of `platform.rs` touch. Method shapes mirror the real
//! `#[cfg(windows)]` API: `hwnd() -> crate::Result<HWND>` where `HWND` is
//! the windows-0.62 newtype `HWND(pub *mut c_void)` whose `.0` is exactly
//! windows-sys's `HWND = *mut c_void`.
//!
//! Everything here is a no-op stub: the point of the harness is SIGNATURE
//! checking, not behavior.

use std::ffi::c_void;

/// windows-0.62 shape: `pub struct HWND(pub *mut c_void)`.
#[repr(transparent)]
#[allow(dead_code)]
pub struct HWND(pub *mut c_void);

#[allow(dead_code)]
pub struct Error;

#[allow(dead_code)]
pub type Result<T> = std::result::Result<T, Error>;

#[allow(dead_code)]
#[derive(Default)]
pub struct WebviewWindow;

#[allow(dead_code)]
impl WebviewWindow {
    pub fn set_focusable(&self, _focusable: bool) -> Result<()> {
        Ok(())
    }
    pub fn set_focus(&self) -> Result<()> {
        Ok(())
    }
    /// Same return shape as tauri's `#[cfg(windows)] hwnd()`.
    pub fn hwnd(&self) -> Result<HWND> {
        Ok(HWND(std::ptr::null_mut()))
    }
}
