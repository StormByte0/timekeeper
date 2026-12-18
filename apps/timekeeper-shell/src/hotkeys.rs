//! Global hotkeys — §5.2, ADR-021/029.
//!
//! * Click is the primary disposition mechanism (webview buttons);
//! * `Ctrl+Shift+Alt+1..5` (macOS: `Cmd+Shift+Alt+1..5`) dispatch the five
//!   dispositions WITHOUT focusing the check-in surface;
//! * `Ctrl+Shift+Alt+Space` focuses the check-in surface for keyboard-only
//!   use — on Windows this temporarily clears `WS_EX_NOACTIVATE`, focuses,
//!   and restores the style + previous foreground window on blur (ADR-021);
//! * `Ctrl+Shift+Alt+P` toggles the pill;
//! * `Ctrl+Shift+Alt+N` (v2 §4.2) quick-captures: opens the main window
//!   focused on the "Add a task" input (`tk://quick_capture`).
//!
//! Held-key repeats are suppressed (§5.2): a chord fires once per press —
//! `Pressed` events are ignored until the matching `Released` arrives.
//! Bindings come from settings (`hotkey_dispatch`, `hotkey_focus`,
//! `hotkey_pill_toggle`, `hotkey_quick_capture`) and are re-registered by
//! restarting the app (documented limitation, see shell README).

use crate::commands;
use crate::platform;
use global_hotkey::hotkey::{Code, HotKey, Modifiers};
use global_hotkey::{GlobalHotKeyEvent, GlobalHotKeyManager};
use serde_json::json;
use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use tauri::{AppHandle, Manager};

/// What a registered hotkey does.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Action {
    StillOnIt,
    Snooze,
    Pause,
    Postpone,
    Done,
    FocusCheckin,
    PillToggle,
    /// v2 §4.2: open the main window focused on the add bar's title input.
    QuickCapture,
}

struct HotkeyState {
    map: HashMap<u32, Action>,
    /// Repeat suppression (§5.2): ids currently held down.
    pressed: std::sync::Mutex<HashMap<u32, bool>>,
}

static HOTKEYS: Mutex<Option<Arc<HotkeyState>>> = Mutex::new(None);

thread_local! {
    /// Held on the main thread for its lifetime side effect: dropping a
    /// `GlobalHotKeyManager` unregisters every chord, and on Windows it
    /// contains a Win32 HWND (`!Send + !Sync`).
    static MANAGER: std::cell::RefCell<Option<GlobalHotKeyManager>> =
        const { std::cell::RefCell::new(None) };
}

/// Register all bindings from settings. Must run on the main thread
/// (Windows message loop requirement — see global-hotkey docs).
pub fn register(app: &tauri::App, engine: crate::SharedEngine) -> tauri::Result<()> {
    let settings = engine.lock().unwrap().settings().clone();
    let manager = match GlobalHotKeyManager::new() {
        Ok(m) => m,
        Err(e) => {
            eprintln!("hotkey registration unavailable (degraded mode): {e}");
            return Ok(());
        }
    };
    let mut map = HashMap::new();
    let mut reg = |manager: &GlobalHotKeyManager, hotkey: HotKey, action: Action| {
        // global-hotkey 0.7: `register` returns Result<()> — the stable id
        // lives on the HotKey itself and is what GlobalHotKeyEvent carries.
        let id = hotkey.id();
        match manager.register(hotkey) {
            Ok(()) => {
                map.insert(id, action);
            }
            Err(e) => {
                // One failed chord degrades to "not registered"; the app
                // keeps running (spec §3.5 requires rejecting conflicting
                // bindings at SET_SETTING time — engine validated uniqueness;
                // OS-level collisions surface here).
                eprintln!("hotkey {action:?} failed to register: {e}");
            }
        }
    };

    let dispatch: Vec<HotKey> = settings
        .hotkey_dispatch
        .iter()
        .filter_map(|s| parse_chord(s))
        .collect();
    const ACTIONS: [Action; 5] = [
        Action::StillOnIt,
        Action::Snooze,
        Action::Pause,
        Action::Postpone,
        Action::Done,
    ];
    for (hotkey, action) in dispatch.into_iter().zip(ACTIONS) {
        reg(&manager, hotkey, action);
    }
    if let Some(h) = parse_chord(&settings.hotkey_focus) {
        reg(&manager, h, Action::FocusCheckin);
    }
    if let Some(h) = parse_chord(&settings.hotkey_pill_toggle) {
        reg(&manager, h, Action::PillToggle);
    }
    if let Some(h) = parse_chord(&settings.hotkey_quick_capture) {
        reg(&manager, h, Action::QuickCapture);
    }

    MANAGER.with(|slot| *slot.borrow_mut() = Some(manager));
    *HOTKEYS.lock().unwrap() = Some(Arc::new(HotkeyState {
        map,
        pressed: std::sync::Mutex::new(HashMap::new()),
    }));
    let _ = app; // manager lives on the main thread; polling happens on the tick thread
    Ok(())
}

/// Poll registered hotkey events. Called from the 1 Hz tick thread —
/// acceptable v1 latency (≤ 1 s; spec §5.2 sets no latency requirement and
/// pre-warnings give users the rhythm). An O1 follow-up may move this to a
/// dedicated listener thread with sub-100 ms latency.
pub fn poll(app: &AppHandle) {
    let state = HOTKEYS.lock().unwrap().clone();
    let Some(state) = state else { return };
    while let Ok(event) = GlobalHotKeyEvent::receiver().try_recv() {
        let id = event.id();
        match event.state() {
            global_hotkey::HotKeyState::Pressed => {
                // Repeat suppression (§5.2): drop repeats until Released.
                let mut pressed = state.pressed.lock().unwrap();
                if pressed.get(&id).copied().unwrap_or(false) {
                    continue;
                }
                pressed.insert(id, true);
                drop(pressed);
                if let Some(action) = state.map.get(&id).copied() {
                    run_action(app, action);
                }
            }
            global_hotkey::HotKeyState::Released => {
                state.pressed.lock().unwrap().remove(&id);
            }
        }
    }
}

fn run_action(app: &AppHandle, action: Action) {
    match action {
        Action::StillOnIt => {
            let _ = commands::dispatch_engine(app, "STILL_ON_IT", json!({}));
        }
        Action::Snooze => {
            // §3.5: the hotkey path uses settings.default_snooze_seconds —
            // not a hardcoded 300 (spec §5.2 binds every snooze affordance
            // to the setting).
            let seconds = commands::snooze_seconds(app);
            let _ = commands::dispatch_engine(app, "SNOOZE", json!({"seconds": seconds}));
        }
        Action::Pause => {
            let _ = commands::dispatch_engine(app, "PAUSE", json!({}));
        }
        Action::Postpone => {
            let _ = commands::dispatch_engine(app, "POSTPONE", json!({}));
        }
        Action::Done => {
            let _ = commands::dispatch_engine(app, "COMPLETE", json!({}));
        }
        Action::FocusCheckin => focus_checkin(app),
        Action::PillToggle => {
            if let Some(w) = app.get_webview_window("pill") {
                if w.is_visible().unwrap_or(false) {
                    let _ = w.hide();
                } else {
                    let _ = w.show();
                }
            }
        }
        Action::QuickCapture => quick_capture(app),
    }
}

/// v2 §4.2: user-initiated open — surfaces the main window (creating it
/// after a close, §2.1 / AC #12) and tells the webview to focus the add
/// bar's title input. The webview owns the focus; the shell only signals.
fn quick_capture(app: &AppHandle) {
    crate::open_main_window(app);
    let _ = tauri::Emitter::emit(app, "tk://quick_capture", ());
}

/// §5.2 focus path. On Windows, `WS_EX_NOACTIVATE` blocks keyboard focus, so
/// the handler captures the previous foreground HWND, temporarily clears
/// the style, focuses the surface, and restores both on blur/dismiss
/// (ADR-021 v1.4). While focused, the webview handles Enter/digits/Esc.
fn focus_checkin(app: &AppHandle) {
    let Some(w) = app.get_webview_window("checkin") else {
        return;
    };
    // Only the return prompt or a ping can be pending; if neither is, focus
    // the pill's check-in state implicitly by showing the surface.
    let _ = w.show();
    platform::focus_non_activating(&w);
}

/// Parse a settings chord string ("Ctrl+Shift+Alt+1") into a `HotKey`.
/// Unknown tokens return `None` (the binding is skipped with a warning).
/// Grammar: modifiers `Ctrl|Cmd|Win` (platform super), `Shift`, `Alt` plus
/// one key token: digits `0-9`, letters `A-Z`, `Space`, `F1-F12`.
fn parse_chord(spec: &str) -> Option<HotKey> {
    let mut mods = Modifiers::empty();
    let mut key: Option<Code> = None;
    for token in spec.split('+') {
        let t = token.trim().to_ascii_lowercase();
        match t.as_str() {
            "ctrl" | "control" => mods |= Modifiers::CONTROL,
            "shift" => mods |= Modifiers::SHIFT,
            "alt" | "option" => mods |= Modifiers::ALT,
            "cmd" | "super" | "win" | "meta" => mods |= Modifiers::SUPER,
            _ => {
                if key.is_some() {
                    return None; // more than one key token
                }
                key = Some(parse_key(&t)?);
            }
        }
    }
    Some(HotKey::new(Some(mods), key?))
}

fn parse_key(t: &str) -> Option<Code> {
    Some(match t {
        "1" => Code::Digit1,
        "2" => Code::Digit2,
        "3" => Code::Digit3,
        "4" => Code::Digit4,
        "5" => Code::Digit5,
        "6" => Code::Digit6,
        "7" => Code::Digit7,
        "8" => Code::Digit8,
        "9" => Code::Digit9,
        "0" => Code::Digit0,
        "space" => Code::Space,
        "a" => Code::KeyA,
        "b" => Code::KeyB,
        "c" => Code::KeyC,
        "d" => Code::KeyD,
        "e" => Code::KeyE,
        "f" => Code::KeyF,
        "g" => Code::KeyG,
        "h" => Code::KeyH,
        "i" => Code::KeyI,
        "j" => Code::KeyJ,
        "k" => Code::KeyK,
        "l" => Code::KeyL,
        "m" => Code::KeyM,
        "n" => Code::KeyN,
        "o" => Code::KeyO,
        "p" => Code::KeyP,
        "q" => Code::KeyQ,
        "r" => Code::KeyR,
        "s" => Code::KeyS,
        "t" => Code::KeyT,
        "u" => Code::KeyU,
        "v" => Code::KeyV,
        "w" => Code::KeyW,
        "x" => Code::KeyX,
        "y" => Code::KeyY,
        "z" => Code::KeyZ,
        "f1" => Code::F1,
        "f2" => Code::F2,
        "f3" => Code::F3,
        "f4" => Code::F4,
        "f5" => Code::F5,
        "f6" => Code::F6,
        "f7" => Code::F7,
        "f8" => Code::F8,
        "f9" => Code::F9,
        "f10" => Code::F10,
        "f11" => Code::F11,
        "f12" => Code::F12,
        _ => return None,
    })
}
