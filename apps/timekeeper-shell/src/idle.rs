//! OS idle input — §8.1.
//!
//! Polls the platform's last-input timestamp. Called once per tick
//! (≤ 1 s, well inside the ≤ 5 s polling bound). Returning `None` puts the
//! engine in the documented degraded mode (spec §0.4 Wayland: no idle
//! detection from the compositor — the engine still detects OS suspend via
//! the clock-divergence seam, and manual pausing still works).

/// Observed OS idle in seconds, or `None` when unavailable.
pub fn observed_idle() -> Option<u64> {
    #[cfg(windows)]
    {
        windows_idle()
    }
    #[cfg(target_os = "macos")]
    {
        macos_idle()
    }
    #[cfg(all(unix, not(target_os = "macos")))]
    {
        x11_idle()
    }
    #[cfg(not(any(unix, windows)))]
    {
        None
    }
}

// ---------------------------------------------------------------------------
// Windows — GetLastInputInfo (ADR-030).
// ---------------------------------------------------------------------------

#[cfg(windows)]
fn windows_idle() -> Option<u64> {
    // windows-sys 0.59: the struct is `LASTINPUTINFO` (GETLASTINPUTINFO is
    // the older windows-rs/0.48-era name and does not exist there).
    use windows_sys::Win32::System::SystemInformation::GetTickCount;
    use windows_sys::Win32::UI::Input::KeyboardAndMouse::{GetLastInputInfo, LASTINPUTINFO};

    // SAFETY: LASTINPUTINFO with cbSize set to the struct size is the
    // documented contract; the buffer is stack-local and uninitialized
    // on purpose (the API only reads cbSize and writes the rest).
    unsafe {
        let mut info = LASTINPUTINFO {
            cbSize: std::mem::size_of::<LASTINPUTINFO>() as u32,
            dwTime: 0,
        };
        if GetLastInputInfo(&mut info) != 0 {
            // `dwTime` is a stamp in the 32-bit GetTickCount domain, which
            // wraps every 49.7 days. Subtracting it from the 64-bit
            // GetTickCount64() counter (instead of the 32-bit GetTickCount)
            // produced garbage idle values on machines with long uptimes:
            // the two counters wrap at different instants. Keeping the whole
            // computation in one wrapping 32-bit domain is correct for the
            // entire OS uptime — a wrap between the input stamp and "now"
            // yields exactly the true delta modulo 2^32, and idle spans
            // (> idle_threshold seconds, queried at 1 Hz) never approach 49
            // days, so wrapping arithmetic cannot alias a fresh idle onset.
            let idle_ms = GetTickCount().wrapping_sub(info.dwTime);
            Some(idle_ms as u64 / 1000)
        } else {
            None
        }
    }
}

// ---------------------------------------------------------------------------
// macOS — CGEventSourceSecondsSinceLastEventType (ADR-030, O2).
// ---------------------------------------------------------------------------

#[cfg(target_os = "macos")]
fn macos_idle() -> Option<u64> {
    use std::ffi::c_void;

    #[repr(C)]
    struct CFTypeRepr(*mut c_void);

    extern "C" {
        fn CGEventSourceSecondsSinceLastEventType(source: *const c_void, event_type: u32) -> f64;
        // kCGEventSourceStateCombinedSessionState == 0
        fn CGEventSourceCreate(state_id: isize) -> *mut c_void;
        fn CFRelease(cf: *const c_void);
    }

    // SAFETY: standard CoreGraphics event-source APIs; the source is
    // created, used once and released.
    unsafe {
        let source = CGEventSourceCreate(0);
        if source.is_null() {
            return None;
        }
        // kCGAnyInputEventType == ~0 (all event types).
        let seconds = CGEventSourceSecondsSinceLastEventType(source, u32::MAX);
        CFRelease(source);
        if seconds.is_finite() && seconds >= 0.0 {
            Some(seconds as u64)
        } else {
            None
        }
    }
}

// ---------------------------------------------------------------------------
// Linux — X11 MIT-SCREEN-SAVER via x11rb (pure-Rust X client).
// Wayland compositors without ext-idle-notify-v1 / the GlobalShortcuts
// portal simply yield None: the documented degraded mode (§0.4, ADR-029).
// ---------------------------------------------------------------------------

#[cfg(all(unix, not(target_os = "macos")))]
fn x11_idle() -> Option<u64> {
    use std::cell::RefCell;
    use x11rb::connection::Connection as _; // .setup()
    use x11rb::protocol::screensaver::ConnectionExt as _;

    thread_local! {
        static CONN: RefCell<Option<(x11rb::rust_connection::RustConnection, u32)>> =
            const { RefCell::new(None) };
    }

    CONN.with(|slot| {
        let mut guard = slot.borrow_mut();
        if guard.is_none() {
            match x11rb::connect(None) {
                Ok((conn, screen_no)) => {
                    // x11rb::connect returns the screen NUMBER; resolve the
                    // root window drawable from the server setup (ADR-030).
                    // MIT-SCREEN-SAVER idle is queried against the root
                    // window. Keep (conn, root) together.
                    match conn.setup().roots.get(screen_no).map(|s| s.root) {
                        Some(root) => *guard = Some((conn, root)),
                        None => return None, // no such screen → degraded
                    }
                }
                Err(_) => return None, // no X server (likely Wayland) → degraded
            }
        }
        // The connection borrow must end before any `*guard = ...` reset,
        // so collect (result, reset) first.
        let mut result = None;
        let mut reset = false;
        if let Some((conn, root)) = guard.as_ref() {
            if let Ok(cookie) = conn.screensaver_query_info(*root) {
                match cookie.reply() {
                    // x11rb names the field `ms_since_user_input` (the C API
                    // called it "idle"); CARD32 milliseconds.
                    Ok(info) => result = Some(info.ms_since_user_input as u64 / 1000),
                    Err(_) => reset = true, // connection died; retry next poll
                }
            }
            // A request error (server without MIT-SCREEN-SAVER, extension
            // missing) leaves `result = None`: the documented degraded mode
            // (§0.4) — engine suspend detection and manual pausing keep
            // working.
        }
        if reset {
            *guard = None;
        }
        result
    })
}
