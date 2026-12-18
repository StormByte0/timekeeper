//! Session-lock detection — §9.3 / §13.4.
//!
//! When a ping or return prompt fires while the OS session is locked, the
//! check-in surface cannot be shown to the user; the shell falls back to an
//! OS notification and re-attempts the surface once the session unlocks
//! (see `main.rs::surface_checkin`).
//!
//! Detection strategy per platform:
//!
//! * **Windows** — `OpenInputDesktop(0, false, DESKTOP_READOBJECTS)` returns
//!   a null handle while the session sits on the secure (Winlogon) lock
//!   desktop, because that desktop's ACL grants access only to SYSTEM.
//!   This is the classic user-mode lock probe (also briefly true during a
//!   UAC elevation prompt, which is an acceptable false positive: the user
//!   cannot interact with our surface then either).
//! * **macOS / Linux (v1)** — no cheap documented probe without extra
//!   session-framework/D-Bus dependencies; `is_locked()` returns `false` and
//!   the `w.show()` failure path in `main.rs` remains the fallback trigger.
//!   Flagged for the O2/O1 spikes (see docs/DEVIATIONS.md).

/// True when the OS session is known to be locked. `false` means "not locked
/// or unknown" — callers treat unknown as unlocked and rely on the
/// show-failure path instead.
pub fn is_locked() -> bool {
    #[cfg(windows)]
    {
        windows_locked()
    }
    #[cfg(not(windows))]
    {
        false
    }
}

#[cfg(windows)]
fn windows_locked() -> bool {
    use windows_sys::Win32::System::StationsAndDesktops::{
        CloseDesktop, OpenInputDesktop, DESKTOP_READOBJECTS,
    };

    // SAFETY: OpenInputDesktop/CloseDesktop touch only the calling thread's
    // desktop handle table. A null return means "cannot see the active input
    // desktop" — on default ACLs that happens exactly while the session is
    // on the secure lock desktop (or a UAC prompt, see module docs).
    unsafe {
        let desktop = OpenInputDesktop(0, 0, DESKTOP_READOBJECTS);
        if desktop.is_null() {
            return true;
        }
        CloseDesktop(desktop);
        false
    }
}
