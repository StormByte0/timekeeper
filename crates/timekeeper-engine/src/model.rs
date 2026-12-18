//! Data model — TK-DESIGN-001 §3.
//!
//! Structs mirror the SQLite schema one-to-one. All persisted timestamps are
//! ISO-8601 (RFC 3339) UTC strings; all durations are integer seconds.

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};

/// RFC3339 encode for persistence.
pub fn ts_encode(t: DateTime<Utc>) -> String {
    t.to_rfc3339()
}

/// RFC3339 decode from persistence. Returns `None` on malformed input
/// (treated as missing by callers, never as a crash).
pub fn ts_decode(s: &str) -> Option<DateTime<Utc>> {
    chrono::DateTime::parse_from_rfc3339(s)
        .ok()
        .map(|d| d.with_timezone(&Utc))
}

// ---------------------------------------------------------------------------
// Enumerations
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum DayStatus {
    Open,
    Closed,
}

impl DayStatus {
    pub fn as_str(&self) -> &'static str {
        match self {
            DayStatus::Open => "OPEN",
            DayStatus::Closed => "CLOSED",
        }
    }
    pub fn parse(s: &str) -> Option<Self> {
        match s {
            "OPEN" => Some(DayStatus::Open),
            "CLOSED" => Some(DayStatus::Closed),
            _ => None,
        }
    }
}

/// Block states — spec §4.1. `PendingReentry` is the idle return-prompt
/// state; terminal states are `Completed`, `Postponed`, `Dropped`.
/// `ping_outstanding` is an orthogonal flag on `Active` (ADR-024), *not*
/// a state.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum BlockState {
    Pending,
    Active,
    Paused,
    PendingReentry,
    Completed,
    Postponed,
    Dropped,
}

impl BlockState {
    pub fn as_str(&self) -> &'static str {
        match self {
            BlockState::Pending => "PENDING",
            BlockState::Active => "ACTIVE",
            BlockState::Paused => "PAUSED",
            BlockState::PendingReentry => "PENDING_REENTRY",
            BlockState::Completed => "COMPLETED",
            BlockState::Postponed => "POSTPONED",
            BlockState::Dropped => "DROPPED",
        }
    }
    pub fn parse(s: &str) -> Option<Self> {
        match s {
            "PENDING" => Some(BlockState::Pending),
            "ACTIVE" => Some(BlockState::Active),
            "PAUSED" => Some(BlockState::Paused),
            "PENDING_REENTRY" => Some(BlockState::PendingReentry),
            "COMPLETED" => Some(BlockState::Completed),
            "POSTPONED" => Some(BlockState::Postponed),
            "DROPPED" => Some(BlockState::Dropped),
            _ => None,
        }
    }
    /// The "single block slot" states (spec §3.2 invariant: at most one block
    /// per day in one of these).
    pub fn occupies_slot(&self) -> bool {
        matches!(
            self,
            BlockState::Pending
                | BlockState::Active
                | BlockState::Paused
                | BlockState::PendingReentry
        )
    }
    pub fn is_terminal(&self) -> bool {
        matches!(
            self,
            BlockState::Completed | BlockState::Postponed | BlockState::Dropped
        )
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum ObligationState {
    Floating,
    Parked,
    ScheduledBlock,
    Superseded,
    Dropped,
    Completed,
}

impl ObligationState {
    pub fn as_str(&self) -> &'static str {
        match self {
            ObligationState::Floating => "FLOATING",
            ObligationState::Parked => "PARKED",
            ObligationState::ScheduledBlock => "SCHEDULED_BLOCK",
            ObligationState::Superseded => "SUPERSEDED",
            ObligationState::Dropped => "DROPPED",
            ObligationState::Completed => "COMPLETED",
        }
    }
    pub fn parse(s: &str) -> Option<Self> {
        match s {
            "FLOATING" => Some(ObligationState::Floating),
            "PARKED" => Some(ObligationState::Parked),
            "SCHEDULED_BLOCK" => Some(ObligationState::ScheduledBlock),
            "SUPERSEDED" => Some(ObligationState::Superseded),
            "DROPPED" => Some(ObligationState::Dropped),
            "COMPLETED" => Some(ObligationState::Completed),
            _ => None,
        }
    }
    /// "Open" for triage purposes (spec §6.8: FLOATING or PARKED).
    pub fn is_open(&self) -> bool {
        matches!(self, ObligationState::Floating | ObligationState::Parked)
    }
}

// ---------------------------------------------------------------------------
// Entities
// ---------------------------------------------------------------------------

/// A rolling day (spec §3.1). Delimited by explicit WAKE/SLEEP intents;
/// never by calendar midnight (ADR-012).
///
/// Schema note: `triage_deferred_at` / `triage_deferred` extend the spec's
/// minimal field list because deferral state must survive restarts (§6.8
/// permits exactly one deferral per day). Recorded in docs/DEVIATIONS.md.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Day {
    pub id: String,
    pub started_at: DateTime<Utc>,
    pub ended_at: Option<DateTime<Utc>>,
    pub status: DayStatus,
    pub triage_completed_at: Option<DateTime<Utc>>,
    /// When the single daily triage deferral was granted (gate temporarily
    /// open while set; `TRIAGE_REOPENED` clears it).
    pub triage_deferred_at: Option<DateTime<Utc>>,
    /// Deferral allowance spent for this day.
    pub triage_deferred: bool,
}

/// The single focus block (spec §3.2). The `ping` is a flag on `Active`,
/// not a state (ADR-024).
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Block {
    pub id: String,
    pub day_id: String,
    /// 1–120 chars (§3.2).
    pub title: String,
    pub planned_seconds: i64,
    /// Monotonic accumulation of *attention time* — the persisted checkpoint.
    /// Live reads MUST use the engine's `elapsed_live` (§3.2).
    pub elapsed_seconds: i64,
    pub ping_interval_seconds: i64,
    pub prewarn_seconds: i64,
    /// Wall-clock ping deadline; paired atomically with
    /// `next_ping_boottime` and the in-memory `next_ping_mono` (§3.2 triple).
    pub next_ping_at: Option<DateTime<Utc>>,
    pub next_ping_boottime: Option<i64>,
    /// Ping countdown frozen on entry to PAUSED; cleared on entry to ACTIVE.
    pub remaining_ping_seconds: Option<i64>,
    /// True only while state == Active (§3.2 invariant).
    pub ping_outstanding: bool,
    pub ping_emitted_at: Option<DateTime<Utc>>,
    /// Boottime token of the ping deadline whose pre-warning was emitted —
    /// deduplicates pre-warnings across recovery/clock re-anchoring (§5.1).
    pub prewarn_emitted_for_ping_boottime: Option<i64>,
    /// Re-emit attempts for the current outstanding ping (0–2, §4.2).
    pub ping_attempts: i64,
    /// True when the block was auto-paused by idle autopause or recovery.
    pub auto_paused: bool,
    /// Idle span recorded at the moment of return, before the prompt.
    pub pending_idle_span_seconds: Option<i64>,
    /// Wall UTC anchor of the current idle onset (atomic quadruple §3.2).
    pub idle_since: Option<DateTime<Utc>>,
    /// Boottime anchor of the current idle onset.
    pub idle_since_boottime: Option<i64>,
    /// Overtime latch: set on upward crossing of `planned_seconds`, reset by
    /// rollback below it; one `OVERTIME_STARTED` per upward crossing.
    pub overtime_started: bool,
    pub last_heartbeat_ts: Option<DateTime<Utc>>,
    pub last_heartbeat_boottime: Option<i64>,
    pub last_heartbeat_boot_id: Option<String>,
    /// Heartbeat checkpoint — restore source on crash (§11), never a live
    /// read source.
    pub elapsed_at_heartbeat: Option<i64>,
    pub state: BlockState,
    pub created_at: DateTime<Utc>,
    pub started_at: Option<DateTime<Utc>>,
    pub ended_at: Option<DateTime<Utc>>,
    pub postpone_count: i64,
    pub source_obligation_id: Option<String>,
}

impl Block {
    /// `remaining_seconds` per spec §3.2: `max(0, planned − elapsed_live)`.
    /// Callers pass the engine's `elapsed_live`.
    pub fn remaining_seconds(&self, elapsed_live: i64) -> i64 {
        (self.planned_seconds - elapsed_live).max(0)
    }
}

/// A movable obligation created from a postponed block (spec §3.3).
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Obligation {
    pub id: String,
    pub title: String,
    /// Always > 0 while open.
    pub remaining_seconds: i64,
    pub postpone_count: i64,
    pub state: ObligationState,
    /// Day whose triage already dispositioned this obligation (§3.3);
    /// stamped by `TRIAGE_DISPOSE` and on mid-day creation (§6.2).
    pub triaged_day_id: Option<String>,
    pub created_at: DateTime<Utc>,
    pub resolved_at: Option<DateTime<Utc>>,
}

/// The optional single recurring check (spec §3.6, ADR-017). At most one
/// instance is supported in v1.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RecurringCheck {
    pub id: String,
    pub label: String,
    /// 900–43200 s.
    pub interval_seconds: i64,
    pub next_due_at: Option<DateTime<Utc>>,
    pub enabled: bool,
    pub last_ack_at: Option<DateTime<Utc>>,
}

/// One append-only event-log row (spec §3.4). The log is never updated or
/// deleted; it is a first-class visible artifact (ADR-014).
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct EventRow {
    pub id: i64,
    pub ts: DateTime<Utc>,
    #[serde(rename = "type")]
    pub event_type: String,
    pub entity_id: Option<String>,
    pub payload: serde_json::Value,
}

/// Event type tokens (spec §3.4 + §10.2). Kept as string constants rather
/// than an enum so the persisted log can be extended without a migration and
/// downstream consumers can match on strings cheaply.
pub mod ev {
    // Day lifecycle
    pub const DAY_STARTED: &str = "DAY_STARTED";
    pub const DAY_ENDED: &str = "DAY_ENDED";
    // Block lifecycle
    pub const BLOCK_CREATED: &str = "BLOCK_CREATED";
    pub const BLOCK_STARTED: &str = "BLOCK_STARTED";
    pub const BLOCK_PAUSED: &str = "BLOCK_PAUSED";
    pub const BLOCK_RESUMED: &str = "BLOCK_RESUMED";
    pub const BLOCK_POSTPONED: &str = "BLOCK_POSTPONED";
    pub const BLOCK_COMPLETED: &str = "BLOCK_COMPLETED";
    pub const BLOCK_DROPPED: &str = "BLOCK_DROPPED";
    pub const OVERTIME_STARTED: &str = "OVERTIME_STARTED";
    // Ping lifecycle
    pub const PING_SCHEDULED: &str = "PING_SCHEDULED";
    pub const PREWARN_EMITTED: &str = "PREWARN_EMITTED";
    pub const PING_EMITTED: &str = "PING_EMITTED";
    pub const PING_REEMITTED: &str = "PING_REEMITTED";
    pub const PING_RESPONDED: &str = "PING_RESPONDED";
    // Obligations
    pub const OBLIGATION_CREATED: &str = "OBLIGATION_CREATED";
    pub const OBLIGATION_SCHEDULED: &str = "OBLIGATION_SCHEDULED";
    pub const OBLIGATION_REVERTED: &str = "OBLIGATION_REVERTED";
    pub const OBLIGATION_SHRUNK: &str = "OBLIGATION_SHRUNK";
    pub const OBLIGATION_DROPPED: &str = "OBLIGATION_DROPPED";
    pub const OBLIGATION_PARKED: &str = "OBLIGATION_PARKED";
    pub const OBLIGATION_PROMOTED: &str = "OBLIGATION_PROMOTED";
    pub const OBLIGATION_SUPERSEDED: &str = "OBLIGATION_SUPERSEDED";
    // Triage
    pub const TRIAGE_DISPOSED: &str = "TRIAGE_DISPOSED";
    pub const TRIAGE_COMPLETED: &str = "TRIAGE_COMPLETED";
    pub const TRIAGE_DEFERRED: &str = "TRIAGE_DEFERRED";
    pub const TRIAGE_REOPENED: &str = "TRIAGE_REOPENED";
    // Idle / power
    pub const IDLE_DETECTED: &str = "IDLE_DETECTED";
    pub const IDLE_RETURN_PROMPTED: &str = "IDLE_RETURN_PROMPTED";
    pub const RETURN_PROMPT_ANSWERED: &str = "RETURN_PROMPT_ANSWERED";
    pub const AUTO_PAUSED: &str = "AUTO_PAUSED";
    pub const SYSTEM_SUSPENDED: &str = "SYSTEM_SUSPENDED";
    pub const SYSTEM_RESUMED: &str = "SYSTEM_RESUMED";
    // System
    pub const QUIET_MODE_CHANGED: &str = "QUIET_MODE_CHANGED";
    pub const SETTINGS_CHANGED: &str = "SETTINGS_CHANGED";
    pub const RECURRING_CHECK_DUE: &str = "RECURRING_CHECK_DUE";
    pub const RECURRING_CHECK_ACKED: &str = "RECURRING_CHECK_ACKED";
    pub const ERROR: &str = "ERROR";
}

// ---------------------------------------------------------------------------
// Payload structs (typed convenience for tests / shell / CLI)
// ---------------------------------------------------------------------------

/// Dispositions used in `PING_RESPONDED` payloads (§4.2): the user action
/// (or automatic trigger) that cleared the outstanding ping.
pub const PING_DISPOSITIONS: [&str; 9] = [
    "still_on_it",
    "snooze",
    "pause",
    "postpone",
    "complete",
    "drop",
    "idle",
    "suspend",
    "quiet_mode",
];
