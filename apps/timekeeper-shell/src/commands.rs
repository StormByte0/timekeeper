//! Tauri commands — the §10 IPC surface exposed to the webviews.
//!
//! Every command is a thin shim: it forwards intents to the engine (the
//! sole writer, ADR-004) and immediately forwards the resulting outbox
//! events so other surfaces stay in sync even when they did not dispatch.

use crate::{forward_outbox, EngineState};
use serde_json::Value;
use tauri::{AppHandle, State};
use timekeeper_engine::{EngineError, HistoryQuery, IntentEnvelope};

/// Serialized error shape for the webview boundary (§10.4):
/// `{ code, message, success_equivalent }` — `E_IDEMPOTENT_REPLAY` carries
/// `success_equivalent: true` so surfaces never show it as an error.
#[derive(serde::Serialize)]
pub struct CmdError {
    pub code: String,
    pub message: String,
    pub success_equivalent: bool,
}

impl From<EngineError> for CmdError {
    fn from(e: EngineError) -> Self {
        CmdError {
            code: e.code().to_string(),
            message: e.to_string(),
            success_equivalent: e.is_success_equivalent(),
        }
    }
}

/// Dispatch one intent envelope (§10.1). The webview generates the
/// `intent_id` (uuid); the engine deduplicates for ≥ 60 s.
#[tauri::command]
pub fn dispatch_intent(
    app: AppHandle,
    engine: State<'_, EngineState>,
    intent: IntentEnvelope,
) -> Result<Value, CmdError> {
    let result = engine.engine().lock().unwrap().dispatch(intent);
    forward_outbox(&app);
    result.map_err(CmdError::from)
}

/// Full `STATE_SNAPSHOT` (§10.3) with computed `elapsed_live`,
/// `remaining_seconds` and the `as_of_ts` interpolation anchor.
#[tauri::command]
pub fn get_snapshot(engine: State<'_, EngineState>) -> Value {
    let snap = engine.engine().lock().unwrap().snapshot();
    serde_json::to_value(snap).unwrap_or(Value::Null)
}

/// Event-log query (§9.4): newest-first, type-filtered.
#[tauri::command]
pub fn get_history(engine: State<'_, EngineState>, query: HistoryQuery) -> Result<Value, CmdError> {
    let page = engine.engine().lock().unwrap().history(&query)?;
    Ok(serde_json::to_value(page).unwrap_or(Value::Null))
}

/// §6.8: user-initiated main-window open (re-opens an expired triage
/// deferral via the badge-only `TRIAGE_REOPENED` path — never force-opens).
#[tauri::command]
pub fn main_window_open(engine: State<'_, EngineState>) {
    engine.engine().lock().unwrap().note_main_window_open();
}

/// Show a surface (§9). The shell owns window visibility; the engine only
/// acknowledges the intent for uniformity.
#[tauri::command]
pub fn show_surface(app: AppHandle, surface: String) -> Result<(), CmdError> {
    show_or_hide(&app, &surface, true)
}

#[tauri::command]
pub fn hide_surface(app: AppHandle, surface: String) -> Result<(), CmdError> {
    show_or_hide(&app, &surface, false)
}

fn show_or_hide(app: &AppHandle, surface: &str, show: bool) -> Result<(), CmdError> {
    use tauri::Manager;
    let window = app.get_webview_window(surface).ok_or_else(|| CmdError {
        code: "E_NOT_FOUND".into(),
        message: format!("unknown surface: {surface}"),
        success_equivalent: false,
    })?;
    if show {
        let _ = window.show();
    } else {
        let _ = window.hide();
        if surface == "checkin" {
            // §5.2 / T7: dismissing the check-in surface ends the temporary
            // focus window — restore WS_EX_NOACTIVATE + set_focusable(false)
            // and hand focus back to the previously-foreground window.
            crate::platform::restore_non_activating(&window);
        }
    }
    Ok(())
}

/// Convenience used by the tray and hotkeys (no webview involved).
pub fn dispatch_engine(app: &AppHandle, name: &str, payload: Value) -> Result<Value, CmdError> {
    use tauri::Manager;
    let Some(state) = app.try_state::<EngineState>() else {
        return Err(CmdError {
            code: "E_INTERNAL".into(),
            message: "engine state missing".into(),
            success_equivalent: false,
        });
    };
    let envelope = IntentEnvelope::new(name, payload);
    let result = state.engine().lock().unwrap().dispatch(envelope);
    forward_outbox(app);
    result.map_err(CmdError::from)
}

/// §3.5 / §5.2: the UI snooze duration comes from
/// `settings.default_snooze_seconds` — never a hardcoded constant. The 300
/// fallback only applies when the engine state is somehow unavailable
/// (pre-setup window), matching the engine's own default.
pub fn snooze_seconds(app: &AppHandle) -> i64 {
    use tauri::Manager;
    app.try_state::<EngineState>()
        .map(|state| {
            state
                .engine()
                .lock()
                .unwrap()
                .settings()
                .default_snooze_seconds
        })
        .unwrap_or(300)
}
