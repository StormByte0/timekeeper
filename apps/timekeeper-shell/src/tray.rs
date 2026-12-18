//! Tray icon + menu — §9.1.
//!
//! The tray exists for the lifetime of the engine. It exposes the current
//! state (day open/closed, block state) plus quick actions, and indicates
//! an outstanding ping or reopened triage via distinct icon states (O3).
//!
//! Icons are embedded with `include_bytes!` at compile time so packaged
//! installs (MSI/NSIS) never depend on the process CWD (§9.1) — the icons
//! ship inside the binary, exactly like the default window icon.

use crate::commands;
use serde_json::json;
use std::sync::Mutex;
use tauri::menu::{Menu, MenuItem};
use tauri::tray::TrayIconBuilder;
use tauri::AppHandle;
use timekeeper_engine::StateSnapshot;

/// Last icon state we set (avoid re-decoding PNGs every second).
static LAST_STATE: Mutex<Option<&'static str>> = Mutex::new(None);

/// Last tooltip text we set (avoid a syscall every second).
static LAST_TOOLTIP: Mutex<Option<String>> = Mutex::new(None);

/// Decode one of the five embedded tray PNGs (32×32 RGBA sources).
fn tray_image(state: &str) -> Option<tauri::image::Image<'static>> {
    let bytes: &'static [u8] = match state {
        "idle" => include_bytes!("../icons/tray-idle.png"),
        "active" => include_bytes!("../icons/tray-active.png"),
        "paused" => include_bytes!("../icons/tray-paused.png"),
        "ping" => include_bytes!("../icons/tray-ping.png"),
        "triage" => include_bytes!("../icons/tray-triage.png"),
        _ => return None,
    };
    tauri::image::Image::from_bytes(bytes).ok()
}

/// Build the tray. Called once from `setup`.
pub fn build(app: &tauri::App) -> tauri::Result<()> {
    let wake = MenuItem::with_id(app, "wake", "Wake", true, None::<&str>)?;
    let sleep = MenuItem::with_id(app, "sleep", "Sleep", true, None::<&str>)?;
    let pause = MenuItem::with_id(app, "pause", "Pause", true, None::<&str>)?;
    let resume = MenuItem::with_id(app, "resume", "Resume", true, None::<&str>)?;
    let postpone = MenuItem::with_id(app, "postpone", "Postpone", true, None::<&str>)?;
    let open_main = MenuItem::with_id(app, "open_main", "Open main window", true, None::<&str>)?;
    let quit = MenuItem::with_id(app, "quit", "Quit", true, None::<&str>)?;
    let menu = Menu::with_items(
        app,
        &[&wake, &sleep, &pause, &resume, &postpone, &open_main, &quit],
    )?;

    let icon = tray_image("idle").or_else(|| app.default_window_icon().cloned());

    let mut builder = TrayIconBuilder::with_id("timekeeper")
        .tooltip("Timekeeper")
        .menu(&menu)
        .show_menu_on_left_click(true)
        .on_menu_event(move |app, event| on_menu(app, event.id.as_ref()));
    if let Some(icon) = icon {
        builder = builder.icon(icon);
    }
    builder.build(app)?;
    Ok(())
}

fn on_menu(app: &AppHandle, id: &str) {
    match id {
        "wake" => {
            let _ = commands::dispatch_engine(app, "WAKE", json!({}));
        }
        "sleep" => {
            let _ = commands::dispatch_engine(app, "SLEEP", json!({}));
        }
        "pause" => {
            let _ = commands::dispatch_engine(app, "PAUSE", json!({}));
        }
        "resume" => {
            let _ = commands::dispatch_engine(app, "RESUME", json!({}));
        }
        "postpone" => {
            let _ = commands::dispatch_engine(app, "POSTPONE", json!({}));
        }
        "open_main" => {
            // §6.8: user-initiated main-window open (recreates the window
            // if a previous close unloaded its webview, §2.1 / AC #12).
            crate::open_main_window(app);
        }
        "quit" => {
            // §10.1/§11: graceful QUIT stamps a final case-2 heartbeat.
            let _ = commands::dispatch_engine(app, "QUIT", json!({}));
            app.exit(0);
        }
        _ => {}
    }
}

/// Update tray icon + tooltip from the latest snapshot. Called on the 1 Hz
/// tick; a cheap no-op when neither state nor tooltip text changed.
pub fn refresh(app: &AppHandle, snap: &StateSnapshot) {
    let Some(tray) = app.tray_by_id("timekeeper") else {
        return;
    };

    // --- icon state (O3): ping > triage > paused > active > idle ---
    let state = tray_state(snap);
    {
        let mut last = LAST_STATE.lock().unwrap();
        if *last != Some(state) {
            if let Some(img) = tray_image(state) {
                let _ = tray.set_icon(Some(img));
                *last = Some(state);
            }
        }
    }

    // --- tooltip (§7.2): past 24h the tray MUST display the elapsed day
    // duration; below that the tooltip stays the plain product name. ---
    let tooltip = day_tooltip(snap);
    let mut last = LAST_TOOLTIP.lock().unwrap();
    if *last != Some(tooltip.clone()) && tray.set_tooltip(Some(&tooltip)).is_ok() {
        *last = Some(tooltip);
    }
}

fn day_tooltip(snap: &StateSnapshot) -> String {
    const DAY: i64 = 86_400;
    if let Some(day) = &snap.day {
        if day.day_elapsed_seconds >= DAY {
            let hours = day.day_elapsed_seconds / 3600;
            let minutes = (day.day_elapsed_seconds % 3600) / 60;
            return format!("Timekeeper — day at {hours}h {minutes:02}m");
        }
    }
    "Timekeeper".to_string()
}

/// Map snapshot → tray icon state (O3): ping outstanding > triage reopened >
/// paused > active > idle.
fn tray_state(snap: &StateSnapshot) -> &'static str {
    if let Some(b) = &snap.block {
        if b.ping_outstanding {
            return "ping";
        }
        match b.state {
            timekeeper_engine::model::BlockState::Paused
            | timekeeper_engine::model::BlockState::PendingReentry => return "paused",
            timekeeper_engine::model::BlockState::Active => return "active",
            _ => {}
        }
    }
    if let Some(d) = &snap.day {
        if d.triage_required {
            return "triage";
        }
    }
    "idle"
}
