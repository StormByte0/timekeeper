//! Timekeeper desktop shell — Tauri v2 (Option A: all surfaces are
//! `WebviewWindow`s, ADR-025/030).
//!
//! Process layout (spec §2):
//! 1. register `tauri-plugin-single-instance` **first** — during plugin init
//!    a second process detects the running instance, surfaces ITS main
//!    window, and exits before touching the advisory lock or the database
//!    (§2.1 / T40 — the lock alone cannot surface anything);
//! 2. in `setup`: acquire the OS advisory lock **before** opening SQLite
//!    (§2.1), open the engine on a background thread (the engine is the
//!    sole writer, ADR-004); surfaces send intents and receive events;
//! 3. build the Tauri app: main window + pill + check-in windows, tray,
//!    global hotkeys, notification fallback;
//! 4. a 1 Hz tick thread drives `Engine::tick` with the platform idle
//!    source, forwards the engine outbox to all webviews, re-attempts the
//!    check-in surface after a §9.3 fallback, and re-anchors pill/check-in
//!    to a live monitor (§13.12, ≤ 2 s).
//!
//! The shell never touches engine state directly: every mutation is an
//! intent through `Engine::dispatch` (ADR-004 sole-writer invariant).

#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")] // no console on release

mod commands;
mod hotkeys;
mod idle;
mod lock;
mod notify;
mod platform;
mod session;
mod tray;

use serde_json::json;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use tauri::Manager;
use timekeeper_engine::{Clocks, Engine, RealClocks, Store};

/// Shared engine handle. The engine is only ever locked briefly (dispatch /
/// tick / snapshot) — never across an await or a webview call.
pub type SharedEngine = Arc<Mutex<Engine>>;

pub struct EngineState(pub SharedEngine);

impl EngineState {
    pub fn engine(&self) -> &SharedEngine {
        &self.0
    }
}

/// Holds the OS advisory lock for the whole process lifetime (§2.1). Kept as
/// managed Tauri state so it is released only at app exit — never when the
/// `setup` closure returns.
pub struct AdvisoryGuard(pub lock::AdvisoryLock);

fn main() {
    tauri::Builder::default()
        // ---- single instance: MUST be the first registered plugin (§2.1) ----
        // The plugin checks for a running instance during plugin init —
        // BEFORE this second process reaches `setup` (advisory lock / DB) —
        // forwards the argv, tells the running instance to surface its main
        // window, and exits the second process. If it is registered after
        // the advisory lock is taken (as in previous revisions), the second
        // process exits at the lock with no chance to notify anyone, and
        // the user sees nothing happen (T40).
        .plugin(tauri_plugin_single_instance::init(|app, _argv, _cwd| {
            // Second launch is a user-initiated open (§2.1): run the §6.8
            // main-window-open hook (triage reopen) and surface/recreate the
            // main window. Best-effort: if the first instance is still inside
            // its own `setup` (sub-second race), the hook is skipped for
            // this open — the engine's own TRIAGE_REOPENED badge covers it.
            open_main_window(app);
        }))
        .plugin(tauri_plugin_notification::init())
        .invoke_handler(tauri::generate_handler![
            commands::dispatch_intent,
            commands::get_snapshot,
            commands::get_history,
            commands::main_window_open,
            commands::show_surface,
            commands::hide_surface
        ])
        .setup(|app| {
            // ---- 1. advisory lock BEFORE SQLite open (§2.1) ----------------
            // Reached only by the first process (the plugin exits every
            // second one earlier). A failure here means the lock exists but
            // the plugin IPC missed it (e.g. a second desktop session):
            // fail fast without writing.
            let db_path = resolve_db_path();
            let advisory = match lock::AdvisoryLock::acquire(&db_path) {
                Ok(l) => l,
                Err(e) => {
                    eprintln!("Timekeeper is already running ({e}); exiting.");
                    std::process::exit(0);
                }
            };
            app.manage(AdvisoryGuard(advisory));

            // ---- 2. engine (sole writer, ADR-004) ---------------------------
            let store = match Store::open(&db_path) {
                Ok(s) => s,
                Err(e) => {
                    eprintln!("cannot open database at {}: {e}", db_path.display());
                    std::process::exit(1);
                }
            };
            let clocks: Arc<dyn Clocks> = Arc::new(RealClocks);
            let engine = match Engine::open(store, clocks) {
                Ok(e) => e,
                Err(e) => {
                    eprintln!("recovery failed: {e}");
                    std::process::exit(1);
                }
            };
            let engine: SharedEngine = Arc::new(Mutex::new(engine));
            app.manage(EngineState(engine.clone()));

            // ---- 3. surfaces ------------------------------------------------
            // Non-activating window styles for pill + check-in (§9.2/§9.3).
            if let Some(w) = app.get_webview_window("pill") {
                let _ = w.set_focusable(false);
                platform::apply_non_activating(&w);
                // The pill starts visible only when a day is open.
                let show = engine.lock().unwrap().snapshot().day.is_some();
                if show {
                    let _ = w.show();
                }
            }
            if let Some(w) = app.get_webview_window("checkin") {
                let _ = w.set_focusable(false);
                platform::apply_non_activating(&w);
                // §5.2 / T7: blur ends the temporary focus window — restore
                // WS_EX_NOACTIVATE + set_focusable(false) and hand focus
                // back to the previously-foreground window.
                let blurred = w.clone();
                w.on_window_event(move |event| {
                    if matches!(event, tauri::WindowEvent::Focused(false)) {
                        platform::restore_non_activating(&blurred);
                    }
                });
            }
            if let Some(w) = app.get_webview_window("main") {
                let _ = w.show(); // first (or only) launch opens the main window
            }

            tray::build(app)?;
            hotkeys::register(app, engine.clone())?;
            let handle = app.handle().clone();
            std::thread::spawn(move || tick_loop(handle, engine));
            Ok(())
        })
        .on_window_event(|window, event| {
            if window.label() == "main" {
                if let tauri::WindowEvent::CloseRequested { api, .. } = event {
                    // §2.1 / AC #12: the main window's webview UNLOADS on
                    // close — destroying the window tears down the WebView2
                    // helpers, so a closed main window leaves the engine-only
                    // process within budget; the engine stays resident in the
                    // tray and the window is re-created on the next
                    // user-initiated open (open_main_window).
                    api.prevent_close();
                    // Destroy outside the event handler to avoid re-entrancy
                    // in the platform event loop; tauri marshals to the main
                    // thread internally.
                    let target = window.clone();
                    std::thread::spawn(move || {
                        let _ = target.destroy();
                    });
                }
            }
        })
        .build(tauri::generate_context!())
        .expect("tauri build failed")
        .run(|_app, event| {
            // §2.1: closing the last webview must not kill the engine — only
            // an explicit QUIT (tray → AppHandle::exit, `code: Some`) may
            // exit; a last-window-close exit request is prevented.
            if let tauri::RunEvent::ExitRequested { api, code, .. } = event {
                if code.is_none() {
                    api.prevent_exit();
                }
            }
        });
}

/// Open (or re-create and open) the main window.
///
/// * §6.8: a user-initiated main-window open runs the triage-reopen hook
///   (badge-only `TRIAGE_REOPENED`) first — never a force-open;
/// * §2.1 / AC #12: after a close destroyed the window, it is re-created
///   with the same geometry as tauri.conf.json.
pub fn open_main_window(app: &tauri::AppHandle) {
    if let Some(state) = app.try_state::<EngineState>() {
        state.engine().lock().unwrap().note_main_window_open();
    }
    match app.get_webview_window("main") {
        Some(w) => {
            let _ = w.show();
            let _ = w.set_focus();
        }
        None => {
            let built = tauri::WebviewWindowBuilder::new(
                app,
                "main",
                tauri::WebviewUrl::App("main.html".into()),
            )
            .title("Timekeeper")
            .inner_size(940.0, 680.0)
            .min_inner_size(720.0, 520.0)
            .resizable(true)
            .build();
            if let Err(e) = built {
                eprintln!("cannot re-create main window: {e}");
            }
        }
    }
}

/// Set while the check-in surface could not be shown (§9.3 fallback active).
static CHECKIN_FALLBACK: AtomicBool = AtomicBool::new(false);

/// §9.3: try to surface the check-in window for a ping / return prompt; on
/// failure (display removed, `show()` error) or while the session is locked,
/// fall back to a passive OS notification and remember to re-attempt.
fn surface_checkin(app: &tauri::AppHandle, body: &str) {
    let Some(w) = app.get_webview_window("checkin") else {
        return;
    };
    if session::is_locked() || w.show().is_err() {
        CHECKIN_FALLBACK.store(true, Ordering::Relaxed);
        notify::notify_passive(app, "Timekeeper", body);
    } else {
        CHECKIN_FALLBACK.store(false, Ordering::Relaxed);
    }
}

/// §9.3: re-attempt the check-in surface once the fallback reason is gone
/// (session unlocked / display back) while the prompt is still outstanding.
/// Called from the 1 Hz tick (≤ 2 s reaction bound).
fn reattempt_checkin(app: &tauri::AppHandle, snap: &timekeeper_engine::StateSnapshot) {
    if !CHECKIN_FALLBACK.load(Ordering::Relaxed) {
        return;
    }
    let still_pending = snap
        .block
        .as_ref()
        .map(|b| b.ping_outstanding || b.return_prompt_pending)
        .unwrap_or(false);
    if !still_pending {
        CHECKIN_FALLBACK.store(false, Ordering::Relaxed);
        return;
    }
    if session::is_locked() {
        return;
    }
    if let Some(w) = app.get_webview_window("checkin") {
        if w.show().is_ok() {
            CHECKIN_FALLBACK.store(false, Ordering::Relaxed);
        }
    }
}

/// §13.12 (≤ 2 s): when the monitor a surface lives on is gone (unplug,
/// mode change), re-anchor it to a live monitor. Windows moves orphaned
/// windows to the primary itself; this is the general safety net (and the
/// Wayland/X path). Polled once per tick.
fn ensure_surfaces_on_live_monitors(app: &tauri::AppHandle) {
    for label in ["pill", "checkin"] {
        let Some(w) = app.get_webview_window(label) else {
            continue;
        };
        let Ok(monitors) = w.available_monitors() else {
            continue;
        };
        if monitors.is_empty() {
            continue;
        }
        let Ok(pos) = w.outer_position() else {
            continue;
        };
        let inside = monitors.iter().any(|m| {
            let p = m.position();
            let s = m.size();
            pos.x >= p.x
                && pos.x < p.x + s.width as i32
                && pos.y >= p.y
                && pos.y < p.y + s.height as i32
        });
        if inside {
            continue;
        }
        // Prefer the monitor at the origin (primary on Windows/macOS/X11),
        // else the first live monitor.
        let target = monitors
            .iter()
            .find(|m| m.position().x == 0 && m.position().y == 0)
            .unwrap_or(&monitors[0]);
        let tp = *target.position();
        let ts = *target.size();
        let ww = w.outer_size().map(|s| s.width as i32).unwrap_or(380);
        // Top-right of the target monitor matches the configured check-in
        // corner; the pill stays draggable, so only its monitor is healed,
        // not the user's exact position.
        let x = tp.x + (ts.width as i32) - ww - 24;
        let y = tp.y + 24;
        let _ = w.set_position(tauri::PhysicalPosition::new(x, y));
    }
}

/// The 1 Hz engine tick + event forwarding loop (§8.1 polling ≤ 5 s,
/// §5.4 1 Hz display cadence).
fn tick_loop(app: tauri::AppHandle, engine: SharedEngine) {
    loop {
        std::thread::sleep(std::time::Duration::from_millis(1000));
        hotkeys::poll(&app);
        let observed = idle::observed_idle();
        let snapshot = {
            let mut eng = engine.lock().unwrap();
            eng.tick(observed);
            eng.snapshot()
        };
        forward_outbox(&app);
        // §10.3: while a block is ACTIVE, push 1 Hz BLOCK_UPDATED ticks so
        // surfaces interpolate locally (they never re-query per second).
        if let Some(block) = &snapshot.block {
            if block.state == timekeeper_engine::model::BlockState::Active {
                let _ = tauri::Emitter::emit(&app, "tk://block_updated", block);
            }
        }
        reattempt_checkin(&app, &snapshot);
        ensure_surfaces_on_live_monitors(&app);
        tray::refresh(&app, &snapshot);
    }
}

/// Drain the engine outbox and forward every surface event to all windows
/// (§10.2). Called after intents, ticks and single-instance callbacks.
pub fn forward_outbox(app: &tauri::AppHandle) {
    let Some(state) = app.try_state::<EngineState>() else {
        return;
    };
    let events = state.engine().lock().unwrap().drain_outbox();
    for ev in events {
        let payload = json!({
            "name": ev.name,
            "ts": ev.ts,
            "payload": ev.payload,
        });
        // PING_EMITTED / RETURN_PROMPT_REQUIRED surface the check-in window
        // (with the §9.3 notification fallback); everything else is delivered
        // to whatever is listening.
        match ev.name.as_str() {
            "PING_EMITTED" | "PING_REEMITTED" => {
                surface_checkin(app, "A check-in is waiting for you.");
            }
            "RETURN_PROMPT_REQUIRED" => {
                surface_checkin(app, "Welcome back — your block is waiting.");
            }
            _ => {}
        }
        let _ = tauri::Emitter::emit(app, "tk://event", payload);
    }
}

fn resolve_db_path() -> std::path::PathBuf {
    // Local-first (ADR-002): user-writable config dir, no roaming.
    let dir = dirs_config_dir().join("Timekeeper");
    if let Err(e) = std::fs::create_dir_all(&dir) {
        eprintln!("cannot create {}: {e}", dir.display());
        std::process::exit(1);
    }
    dir.join("timekeeper.db")
}

fn dirs_config_dir() -> std::path::PathBuf {
    // Deliberately dependency-free: the three platforms the spec targets.
    #[cfg(target_os = "windows")]
    {
        if let Some(base) = std::env::var_os("APPDATA") {
            return std::path::PathBuf::from(base);
        }
        std::path::PathBuf::from(".")
    }
    #[cfg(target_os = "macos")]
    {
        if let Some(home) = std::env::var_os("HOME") {
            return std::path::PathBuf::from(home)
                .join("Library")
                .join("Application Support");
        }
        std::path::PathBuf::from(".")
    }
    #[cfg(all(unix, not(target_os = "macos")))]
    {
        if let Some(xdg) = std::env::var_os("XDG_CONFIG_HOME") {
            return std::path::PathBuf::from(xdg);
        }
        if let Some(home) = std::env::var_os("HOME") {
            return std::path::PathBuf::from(home).join(".config");
        }
        std::path::PathBuf::from(".")
    }
    #[cfg(not(any(unix, windows)))]
    {
        std::path::PathBuf::from(".")
    }
}
