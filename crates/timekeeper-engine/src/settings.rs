//! Settings — TK-DESIGN-001 §3.5.
//!
//! Key-value persisted in SQLite; typed here with range validation,
//! cross-validation invariants (§3.5) and per-platform hotkey defaults
//! (ADR-029).

use crate::error::{hotkey_conflict, invalid_setting, EngineResult};
use serde::{Deserialize, Serialize};
use serde_json::Value;

/// All settings with defaults, ranges and cross-validation (spec §3.5).
///
/// Range and cross-validation rules are enforced on every `SET_SETTING`
/// (rejecting with `E_INVALID_SETTING` / `E_HOTKEY_CONFLICT`), both when a
/// single key changes and when defaults are loaded.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct Settings {
    /// Max FLOATING obligations. Default 5, range 1–10.
    pub max_floating: i64,
    /// Default per-block ping interval. Default 1500 s, range 300–7200 s.
    pub default_ping_interval: i64,
    /// Default pre-warning lead. Default 120 s, range 0–600 s.
    pub default_prewarn: i64,
    /// Snooze used by ping-timeout auto-resolve. Default 300 s, range 60–1800 s.
    pub default_snooze_seconds: i64,
    /// Idle → PENDING_REENTRY threshold. Default 300 s, range 60–3600 s.
    pub idle_threshold: i64,
    /// Idle → auto-pause threshold. Default 900 s, range 120–7200 s.
    pub idle_autopause: i64,
    /// Return-prompt presence timeout (ADR-031). Default 300 s, range 60–1800 s.
    pub return_prompt_timeout_seconds: i64,
    /// Default shrink target. Default 600 s, range 60–3600 s.
    pub shrink_target: i64,
    /// Postpones below this are drops (ADR-020). Default 60 s, range 30–600 s.
    pub min_chunk: i64,
    /// Ping grace after resume/claim (§4.3). Default 60 s, range 0–300 s.
    pub reentry_grace_seconds: i64,
    /// Heartbeat cadence while ACTIVE (ADR-023). Default 15 s, range 5–30 s.
    pub heartbeat_interval_seconds: i64,
    /// Master ping/prewarn/recurring suppression (§5.5). Default false.
    pub quiet_mode: bool,
    /// TRIAGE_REOPENED reminder window after a deferral. Default 1800 s,
    /// range 300–7200 s.
    pub triage_defer_reminder_seconds: i64,
    /// Five disposition chords, index order:
    /// Still on it, Snooze, Pause, Postpone, Done (§5.2, ADR-029).
    pub hotkey_dispatch: Vec<String>,
    /// Focus-the-check-in-surface chord (§5.2).
    pub hotkey_focus: String,
    /// Pill show/hide chord (§9.2).
    pub hotkey_pill_toggle: String,
    /// v2 §4.2: global quick-capture chord — opens the main window focused
    /// on the "Add a task" input (default Ctrl/Cmd+Shift+Alt+N).
    pub hotkey_quick_capture: String,
    /// Sound policy token interpreted by the shell ("default" | "none").
    pub ping_sound: String,
    /// Tray policy token interpreted by the shell ("always" | "on-demand").
    pub tray_behavior: String,
    /// Pill opacity. Default 0.9, range 0.2–1.0.
    pub pill_opacity: f64,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            max_floating: 5,
            default_ping_interval: 1500,
            default_prewarn: 120,
            default_snooze_seconds: 300,
            idle_threshold: 300,
            idle_autopause: 900,
            return_prompt_timeout_seconds: 300,
            shrink_target: 600,
            min_chunk: 60,
            reentry_grace_seconds: 60,
            heartbeat_interval_seconds: 15,
            quiet_mode: false,
            triage_defer_reminder_seconds: 1800,
            hotkey_dispatch: default_dispatch_hotkeys(),
            hotkey_focus: default_focus_hotkey(),
            hotkey_pill_toggle: default_pill_hotkey(),
            hotkey_quick_capture: default_quick_capture_hotkey(),
            ping_sound: "default".to_string(),
            tray_behavior: "always".to_string(),
            pill_opacity: 0.9,
        }
    }
}

fn is_macos() -> bool {
    cfg!(target_os = "macos")
}

fn modifier_prefix() -> &'static str {
    // ADR-029: Cmd+Shift+Alt on macOS; Ctrl+Shift+Alt elsewhere.
    if is_macos() {
        "Cmd+Shift+Alt"
    } else {
        "Ctrl+Shift+Alt"
    }
}

fn default_dispatch_hotkeys() -> Vec<String> {
    let p = modifier_prefix();
    (1..=5).map(|i| format!("{p}+{i}")).collect()
}

fn default_focus_hotkey() -> String {
    format!("{}+Space", modifier_prefix())
}

fn default_pill_hotkey() -> String {
    format!("{}+P", modifier_prefix())
}

fn default_quick_capture_hotkey() -> String {
    format!("{}+N", modifier_prefix())
}

/// §5.3 per-block ping interval bounds. The `dev-bounds-bypass` feature
/// relaxes them for developer/test builds only (guarded in lib.rs).
pub fn ping_interval_bounds() -> (i64, i64) {
    if cfg!(feature = "dev-bounds-bypass") {
        (1, 86_400)
    } else {
        (300, 7200)
    }
}

/// Prewarn bounds: 0–600 s (§3.5 `default_prewarn` range; per-block
/// `prewarn_seconds` uses the same bound).
pub const PREWARN_BOUNDS: (i64, i64) = (0, 600);

impl Settings {
    /// Validate a single `key = value` assignment against the full §3.5
    /// rules, returning the updated struct on success.
    ///
    /// Cross-validation (§3.5) is evaluated against the *resulting* settings:
    /// * `idle_threshold < idle_autopause`
    /// * `default_prewarn < default_ping_interval`
    /// * `min_chunk <= default_ping_interval`
    /// * all hotkey bindings pairwise distinct
    pub fn set_key(&self, key: &str, raw: Value) -> EngineResult<Settings> {
        let mut next = self.clone();
        match key {
            "max_floating" => next.max_floating = expect_int(key, raw, 1, 10)?,
            "default_ping_interval" => {
                let (lo, hi) = ping_interval_bounds();
                next.default_ping_interval = expect_int(key, raw, lo, hi)?;
            }
            "default_prewarn" => {
                next.default_prewarn = expect_int(key, raw, PREWARN_BOUNDS.0, PREWARN_BOUNDS.1)?
            }
            "default_snooze_seconds" => {
                next.default_snooze_seconds = expect_int(key, raw, 60, 1800)?
            }
            "idle_threshold" => next.idle_threshold = expect_int(key, raw, 60, 3600)?,
            "idle_autopause" => next.idle_autopause = expect_int(key, raw, 120, 7200)?,
            "return_prompt_timeout_seconds" => {
                next.return_prompt_timeout_seconds = expect_int(key, raw, 60, 1800)?
            }
            "shrink_target" => next.shrink_target = expect_int(key, raw, 60, 3600)?,
            "min_chunk" => next.min_chunk = expect_int(key, raw, 30, 600)?,
            "reentry_grace_seconds" => next.reentry_grace_seconds = expect_int(key, raw, 0, 300)?,
            "heartbeat_interval_seconds" => {
                next.heartbeat_interval_seconds = expect_int(key, raw, 5, 30)?
            }
            "triage_defer_reminder_seconds" => {
                next.triage_defer_reminder_seconds = expect_int(key, raw, 300, 7200)?
            }
            "quiet_mode" => next.quiet_mode = expect_bool(key, raw)?,
            "hotkey_dispatch" => {
                let list: Vec<String> = serde_json::from_value(raw).map_err(|e| {
                    invalid_setting(format!("{key}: expected array of strings ({e})"))
                })?;
                if list.len() != 5 {
                    return Err(invalid_setting(format!(
                        "{key}: expected exactly 5 dispatch chords (Still on it, Snooze, Pause, Postpone, Done)"
                    )));
                }
                if list.iter().any(|s| s.trim().is_empty()) {
                    return Err(invalid_setting(format!("{key}: empty hotkey string")));
                }
                next.hotkey_dispatch = list;
            }
            "hotkey_focus" => {
                let s = expect_string(key, raw)?;
                if s.trim().is_empty() {
                    return Err(invalid_setting(format!("{key}: empty hotkey string")));
                }
                next.hotkey_focus = s;
            }
            "hotkey_pill_toggle" => {
                let s = expect_string(key, raw)?;
                if s.trim().is_empty() {
                    return Err(invalid_setting(format!("{key}: empty hotkey string")));
                }
                next.hotkey_pill_toggle = s;
            }
            "hotkey_quick_capture" => {
                let s = expect_string(key, raw)?;
                if s.trim().is_empty() {
                    return Err(invalid_setting(format!("{key}: empty hotkey string")));
                }
                next.hotkey_quick_capture = s;
            }
            "ping_sound" => {
                let s = expect_string(key, raw)?;
                if s != "default" && s != "none" {
                    return Err(invalid_setting(format!(
                        "{key}: must be \"default\" or \"none\""
                    )));
                }
                next.ping_sound = s;
            }
            "tray_behavior" => {
                let s = expect_string(key, raw)?;
                if s != "always" && s != "on-demand" {
                    return Err(invalid_setting(format!(
                        "{key}: must be \"always\" or \"on-demand\""
                    )));
                }
                next.tray_behavior = s;
            }
            "pill_opacity" => {
                let v = serde_json::from_value::<f64>(raw.clone())
                    .map_err(|e| invalid_setting(format!("{key}: expected number ({e})")))?;
                if !(0.2..=1.0).contains(&v) {
                    return Err(invalid_setting(format!("{key}: must be within 0.2–1.0")));
                }
                next.pill_opacity = v;
            }
            other => {
                return Err(invalid_setting(format!("unknown settings key: {other}")));
            }
        }
        next.cross_validate()?;
        Ok(next)
    }

    /// §3.5 cross-validation invariants.
    pub fn cross_validate(&self) -> EngineResult<()> {
        if self.idle_threshold >= self.idle_autopause {
            return Err(invalid_setting(format!(
                "idle_threshold ({}) must be < idle_autopause ({})",
                self.idle_threshold, self.idle_autopause
            )));
        }
        if self.default_prewarn >= self.default_ping_interval {
            return Err(invalid_setting(format!(
                "default_prewarn ({}) must be < default_ping_interval ({})",
                self.default_prewarn, self.default_ping_interval
            )));
        }
        if self.min_chunk > self.default_ping_interval {
            return Err(invalid_setting(format!(
                "min_chunk ({}) must be <= default_ping_interval ({})",
                self.min_chunk, self.default_ping_interval
            )));
        }
        // Hotkey uniqueness across all eight bindings (v2 adds the
        // quick-capture chord).
        let mut all: Vec<&str> = Vec::with_capacity(8);
        all.extend(self.hotkey_dispatch.iter().map(|s| s.as_str()));
        all.push(self.hotkey_focus.as_str());
        all.push(self.hotkey_pill_toggle.as_str());
        all.push(self.hotkey_quick_capture.as_str());
        for i in 0..all.len() {
            for j in (i + 1)..all.len() {
                if all[i].eq_ignore_ascii_case(all[j]) {
                    return Err(hotkey_conflict(format!(
                        "hotkey binding '{}' registered twice",
                        all[i]
                    )));
                }
            }
        }
        Ok(())
    }

    /// Map view for snapshots / settings UI. Order follows §3.5.
    pub fn to_map(&self) -> serde_json::Map<String, Value> {
        let mut m = serde_json::Map::new();
        m.insert("max_floating".into(), json!(self.max_floating));
        m.insert(
            "default_ping_interval".into(),
            json!(self.default_ping_interval),
        );
        m.insert("default_prewarn".into(), json!(self.default_prewarn));
        m.insert(
            "default_snooze_seconds".into(),
            json!(self.default_snooze_seconds),
        );
        m.insert("idle_threshold".into(), json!(self.idle_threshold));
        m.insert("idle_autopause".into(), json!(self.idle_autopause));
        m.insert(
            "return_prompt_timeout_seconds".into(),
            json!(self.return_prompt_timeout_seconds),
        );
        m.insert("shrink_target".into(), json!(self.shrink_target));
        m.insert("min_chunk".into(), json!(self.min_chunk));
        m.insert(
            "reentry_grace_seconds".into(),
            json!(self.reentry_grace_seconds),
        );
        m.insert(
            "heartbeat_interval_seconds".into(),
            json!(self.heartbeat_interval_seconds),
        );
        m.insert("quiet_mode".into(), json!(self.quiet_mode));
        m.insert(
            "triage_defer_reminder_seconds".into(),
            json!(self.triage_defer_reminder_seconds),
        );
        m.insert("hotkey_dispatch".into(), json!(self.hotkey_dispatch));
        m.insert("hotkey_focus".into(), json!(self.hotkey_focus));
        m.insert("hotkey_pill_toggle".into(), json!(self.hotkey_pill_toggle));
        m.insert(
            "hotkey_quick_capture".into(),
            json!(self.hotkey_quick_capture),
        );
        m.insert("ping_sound".into(), json!(self.ping_sound));
        m.insert("tray_behavior".into(), json!(self.tray_behavior));
        m.insert("pill_opacity".into(), json!(self.pill_opacity));
        m
    }
}

fn expect_int(key: &str, raw: Value, lo: i64, hi: i64) -> EngineResult<i64> {
    let v: i64 = serde_json::from_value(raw)
        .map_err(|e| invalid_setting(format!("{key}: expected integer ({e})")))?;
    if !(lo..=hi).contains(&v) {
        return Err(invalid_setting(format!(
            "{key}: {v} outside range {lo}–{hi}"
        )));
    }
    Ok(v)
}

fn expect_bool(key: &str, raw: Value) -> EngineResult<bool> {
    serde_json::from_value(raw)
        .map_err(|e| invalid_setting(format!("{key}: expected boolean ({e})")))
}

fn expect_string(key: &str, raw: Value) -> EngineResult<String> {
    serde_json::from_value(raw).map_err(|e| invalid_setting(format!("{key}: expected string ({e}")))
}

use serde_json::json;
