//! Public API types shared by the engine, shell, CLI and tests — spec §10.
//!
//! * [`IntentEnvelope`] — the versioned, idempotent intent wrapper every
//!   surface must use (§10).
//! * [`SurfaceEvent`] — engine-to-surface push (§10.2), drained from the
//!   engine outbox after every dispatch/tick.
//! * [`StateSnapshot`] — the §10.3 snapshot with computed `elapsed_live`,
//!   `remaining_seconds` and an `as_of_ts` anchor so surfaces never render a
//!   stale checkpoint.

use crate::model::{Block, BlockState, Day, DayStatus, Obligation, RecurringCheck};
use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};

/// Intent envelope (§10). `intent_id` MUST be a client-generated UUID;
/// duplicates within ≥ 60 s are deduplicated.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct IntentEnvelope {
    pub intent_id: String,
    pub name: String,
    #[serde(default)]
    pub payload: serde_json::Value,
    /// Client wall timestamp (informational).
    #[serde(default)]
    pub ts: Option<String>,
}

impl IntentEnvelope {
    /// Convenience constructor used by tests and the CLI.
    pub fn new(name: &str, payload: serde_json::Value) -> Self {
        Self {
            intent_id: uuid::Uuid::new_v4().to_string(),
            name: name.to_string(),
            payload,
            ts: None,
        }
    }

    /// Construct with a fixed id (dedup tests).
    pub fn with_id(intent_id: &str, name: &str, payload: serde_json::Value) -> Self {
        Self {
            intent_id: intent_id.to_string(),
            name: name.to_string(),
            payload,
            ts: None,
        }
    }

    pub fn payload_as<T: for<'de> Deserialize<'de>>(&self) -> Result<T, crate::error::EngineError> {
        serde_json::from_value(self.payload.clone())
            .map_err(|e| crate::error::invalid_payload(format!("{}: {e}", self.name)))
    }
}

/// One engine → surface event (§10.2). `name` is the event token; `payload`
/// is JSON. Log-worthy events are *also* appended to the persistent event
/// log (§3.4) — the outbox is the transient transport view.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SurfaceEvent {
    pub name: String,
    pub ts: DateTime<Utc>,
    pub payload: serde_json::Value,
}

impl SurfaceEvent {
    pub fn new(name: impl Into<String>, ts: DateTime<Utc>, payload: serde_json::Value) -> Self {
        Self {
            name: name.into(),
            ts,
            payload,
        }
    }
}

// ---------------------------------------------------------------------------
// Snapshot (§10.3)
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DayView {
    pub id: String,
    pub started_at: DateTime<Utc>,
    pub status: DayStatus,
    /// Seconds since `started_at` (rolling day, not calendar-bound).
    pub day_elapsed_seconds: i64,
    pub triage_required: bool,
    pub triage_deferred: bool,
    pub triage_completed_at: Option<DateTime<Utc>>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct BlockView {
    pub id: String,
    pub title: String,
    pub state: BlockState,
    pub planned_seconds: i64,
    /// Computed live value (§3.2) — never the stale checkpoint.
    pub elapsed_live: i64,
    pub remaining_seconds: i64,
    pub ping_interval_seconds: i64,
    pub prewarn_seconds: i64,
    /// Seconds until the next scheduled ping (from the snapshot anchor),
    /// when a deadline is scheduled.
    pub next_ping_in_seconds: Option<i64>,
    pub ping_outstanding: bool,
    pub overtime_started: bool,
    pub auto_paused: bool,
    /// Idle span recorded for the pending return prompt, if any.
    pub pending_idle_span_seconds: Option<i64>,
    /// Whether `CLAIM_IDLE` is currently offered (§8.3 claim window).
    pub can_claim_idle: bool,
    /// Whether a return prompt is pending (PENDING_REENTRY prompt or
    /// auto-paused return).
    pub return_prompt_pending: bool,
    /// True while the engine has detected a live idle onset on an ACTIVE
    /// block (anchors set): the pre-threshold window before
    /// `PENDING_REENTRY`. The pill renders this as a subdued state.
    pub idle_onset_active: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ObligationView {
    pub id: String,
    pub title: String,
    pub remaining_seconds: i64,
    pub remaining_minutes: i64,
    pub postpone_count: i64,
    pub state: crate::model::ObligationState,
    /// §6.7 repetition signal: `postpone_count >= 4` drives a non-blocking
    /// Shrink/Drop affordance in the obligation view.
    pub repetition_flag: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DayStats {
    pub blocks_completed: i64,
    pub blocks_postponed: i64,
    pub obligations_floating: i64,
    pub total_obligation_minutes: i64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RecurringCheckView {
    pub label: String,
    pub interval_seconds: i64,
    pub enabled: bool,
    pub next_due_at: Option<DateTime<Utc>>,
    /// A passive notice is currently outstanding (waits while a block ping
    /// is outstanding; at most one pending notice, §3.6).
    pub notice_pending: bool,
}

/// Full state snapshot (§10.3): day, live block, floating/parked obligations,
/// outstanding prompt/ping, quiet mode, recurring check, day stats.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct StateSnapshot {
    /// Anchor for interpolating displays: all computed values are "as of"
    /// this wall time paired with `boottime_mono`.
    pub as_of_ts: DateTime<Utc>,
    pub boottime_mono: i64,
    pub day: Option<DayView>,
    pub block: Option<BlockView>,
    pub floating: Vec<ObligationView>,
    pub parked: Vec<ObligationView>,
    pub quiet_mode: bool,
    pub recurring_check: Option<RecurringCheckView>,
    pub stats: DayStats,
    pub settings: std::collections::BTreeMap<String, serde_json::Value>,
}

/// History query (§9.4): chronological with type filtering.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct HistoryQuery {
    /// Filter by event type token; `None` = all.
    #[serde(default)]
    pub event_type: Option<String>,
    /// Newest-first pagination.
    #[serde(default = "default_limit")]
    pub limit: i64,
    #[serde(default)]
    pub offset: i64,
}

fn default_limit() -> i64 {
    200
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct HistoryPage {
    pub rows: Vec<crate::model::EventRow>,
    pub total: i64,
}

// ---------------------------------------------------------------------------
// Payload structs for typed intents (§10.1)
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Deserialize)]
pub struct CreateBlockPayload {
    pub title: String,
    pub planned_seconds: i64,
    pub ping_interval_seconds: Option<i64>,
    pub prewarn_seconds: Option<i64>,
}

#[derive(Debug, Clone, Deserialize)]
pub struct StartBlockPayload {
    pub block_id: String,
}

#[derive(Debug, Clone, Deserialize)]
pub struct SnoozePayload {
    pub seconds: i64,
}

#[derive(Debug, Clone, Deserialize)]
pub struct ObligationIdPayload {
    pub obligation_id: String,
}

#[derive(Debug, Clone, Deserialize)]
pub struct ShrinkPayload {
    pub obligation_id: String,
    pub seconds: i64,
}

#[derive(Debug, Clone, Deserialize)]
pub struct TriageDisposePayload {
    pub obligation_id: String,
    pub action: String,
    pub seconds: Option<i64>,
}

#[derive(Debug, Clone, Deserialize)]
pub struct QuietModePayload {
    pub enabled: bool,
}

#[derive(Debug, Clone, Deserialize)]
pub struct RecurringCheckPayload {
    pub enabled: bool,
    pub label: Option<String>,
    pub interval_seconds: Option<i64>,
}

#[derive(Debug, Clone, Deserialize)]
pub struct SettingPayload {
    pub key: String,
    pub value: serde_json::Value,
}

#[derive(Debug, Clone, Deserialize)]
pub struct SurfacePayload {
    pub surface: String,
}

// ---------------------------------------------------------------------------
// Helpers building snapshot views from entities
// ---------------------------------------------------------------------------

pub fn day_view(day: &Day, triage_required: bool, now: DateTime<Utc>) -> DayView {
    DayView {
        id: day.id.clone(),
        started_at: day.started_at,
        status: day.status,
        day_elapsed_seconds: (now - day.started_at).num_seconds().max(0),
        triage_required,
        triage_deferred: day.triage_deferred_at.is_some(),
        triage_completed_at: day.triage_completed_at,
    }
}

pub fn block_view(
    block: &Block,
    elapsed_live: i64,
    now_boottime: i64,
    can_claim_idle: bool,
    return_prompt_pending: bool,
    idle_onset_active: bool,
) -> BlockView {
    let next_ping_in = block.next_ping_boottime.map(|d| (d - now_boottime).max(0));
    BlockView {
        id: block.id.clone(),
        title: block.title.clone(),
        state: block.state,
        planned_seconds: block.planned_seconds,
        elapsed_live,
        remaining_seconds: block.remaining_seconds(elapsed_live),
        ping_interval_seconds: block.ping_interval_seconds,
        prewarn_seconds: block.prewarn_seconds,
        next_ping_in_seconds: next_ping_in,
        ping_outstanding: block.ping_outstanding,
        overtime_started: block.overtime_started,
        auto_paused: block.auto_paused,
        pending_idle_span_seconds: block.pending_idle_span_seconds,
        can_claim_idle,
        return_prompt_pending,
        idle_onset_active,
    }
}

pub fn obligation_view(o: &Obligation) -> ObligationView {
    ObligationView {
        id: o.id.clone(),
        title: o.title.clone(),
        remaining_seconds: o.remaining_seconds,
        remaining_minutes: o.remaining_seconds / 60,
        postpone_count: o.postpone_count,
        state: o.state,
        repetition_flag: o.postpone_count >= 4,
    }
}

pub fn recurring_view(rc: &RecurringCheck, notice_pending: bool) -> RecurringCheckView {
    RecurringCheckView {
        label: rc.label.clone(),
        interval_seconds: rc.interval_seconds,
        enabled: rc.enabled,
        next_due_at: rc.next_due_at,
        notice_pending,
    }
}
