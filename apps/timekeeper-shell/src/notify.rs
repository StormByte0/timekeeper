//! OS notification fallback — §9.3 / §13.4.
//!
//! When the check-in surface cannot be shown (display removed, session
//! locked, `show()` failure), the shell falls back to an OS notification via
//! `tauri-plugin-notification`.
//!
//! Scope note (v1): the spec's *interactive* toast (registerActionTypes +
//! onAction) requires the plugin's JS surface in a packaged build; the Rust
//! path ships the spec-sanctioned degraded form — a **passive** notification
//! — and re-attempts the check-in surface as soon as the session unlocks
//! (`main.rs::CHECKIN_FALLBACK` + the 1 Hz tick, ≤ 2 s reaction).
//! Interactive actions remain an O1/packaging follow-up; see
//! docs/DEVIATIONS.md.

use tauri::AppHandle;
use tauri_plugin_notification::NotificationExt;

/// Fire the passive fallback notification. Never panics and never blocks the
/// tick loop; failures (missing notification daemon, Do-Not-Disturb) are
/// logged — the surface re-attempt path remains active regardless.
pub fn notify_passive(app: &AppHandle, title: &str, body: &str) {
    let result = app.notification().builder().title(title).body(body).show();
    if let Err(e) = result {
        eprintln!("notification fallback failed: {e}");
    }
}
