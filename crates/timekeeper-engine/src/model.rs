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
    /// §2.1/§2.3 (v2): `None` = untimed (open-ended) block — counts up
    /// with pings, never `OVERTIME_STARTED`; else `>= 30` (intent-level
    /// `CREATE_BLOCK` requires `>= 60` when present).
    pub planned_seconds: Option<i64>,
    /// §2.3 (v2): zero-debt exit trait. `SKIP_CLEAN` never creates a
    /// FLOATING/PARKED obligation on POSTPONE/DROP/COMPLETE/SLEEP/SWITCH.
    pub on_unfinished: OnUnfinished,
    /// §2.3 (v2): optional UI preset tag ("task"/"leisure"/"routine"/"custom").
    pub preset_tag: Option<String>,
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
    /// `remaining_seconds` per spec §3.2: `max(0, planned − elapsed_live)`;
    /// `None` for untimed blocks (v2 §2.1 — UI hides remaining/overtime).
    /// Callers pass the engine's `elapsed_live`.
    pub fn remaining_seconds(&self, elapsed_live: i64) -> Option<i64> {
        self.planned_seconds.map(|p| (p - elapsed_live).max(0))
    }
}

/// A movable obligation created from a postponed block (spec §3.3).
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Obligation {
    pub id: String,
    pub title: String,
    /// `Some(> 0)` while open and timed; `None` = untimed task in the
    /// queue (v2 §2.1: `CREATE_OBLIGATION {planned_seconds: null}` and
    /// postponing an untimed block).
    pub remaining_seconds: Option<i64>,
    /// v2 §4.1: UI preset tag copied from the block at postpone time or set
    /// by `CREATE_OBLIGATION`.
    pub preset_tag: Option<String>,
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
    // v2 (TK-DESIGN-002 §4.1/§5.2)
    pub const BLOCK_UPDATED: &str = "BLOCK_UPDATED";
    pub const ROUTINE_CREATED: &str = "ROUTINE_CREATED";
    pub const ROUTINE_UPDATED: &str = "ROUTINE_UPDATED";
    pub const ROUTINE_DELETED: &str = "ROUTINE_DELETED";
    pub const ROUTINE_MATERIALIZED: &str = "ROUTINE_MATERIALIZED";
    pub const ROUTINE_WINDOW_APPROACHING: &str = "ROUTINE_WINDOW_APPROACHING";
    pub const ROUTINE_COMPLETED: &str = "ROUTINE_COMPLETED";
    pub const ROUTINE_SKIPPED: &str = "ROUTINE_SKIPPED";
    pub const ALERT_CREATED: &str = "ALERT_CREATED";
    pub const ALERT_UPDATED: &str = "ALERT_UPDATED";
    pub const ALERT_DELETED: &str = "ALERT_DELETED";
    pub const ALERT_DUE: &str = "ALERT_DUE";
    pub const ALERT_ACKED: &str = "ALERT_ACKED";
    pub const ALERT_SNOOZED: &str = "ALERT_SNOOZED";
    pub const CHECKLIST_ITEM_ADDED: &str = "CHECKLIST_ITEM_ADDED";
    pub const CHECKLIST_ITEM_TOGGLED: &str = "CHECKLIST_ITEM_TOGGLED";
    pub const CHECKLIST_ITEM_DELETED: &str = "CHECKLIST_ITEM_DELETED";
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

// ---------------------------------------------------------------------------
// v2 (TK-DESIGN-002 §0.5) — composable behavior traits
// ---------------------------------------------------------------------------

/// §0.5 `on_unfinished` — debt behavior when a block ends unfinished.
/// `QUEUE_DEBT` = v1 semantics (FLOATING/PARKED obligation + triage);
/// `SKIP_CLEAN` = zero-debt (§2.3), never enters triage.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum OnUnfinished {
    QueueDebt,
    SkipClean,
}

impl OnUnfinished {
    pub fn as_str(&self) -> &'static str {
        match self {
            OnUnfinished::QueueDebt => "QUEUE_DEBT",
            OnUnfinished::SkipClean => "SKIP_CLEAN",
        }
    }
    pub fn parse(s: &str) -> Option<Self> {
        match s {
            "QUEUE_DEBT" => Some(OnUnfinished::QueueDebt),
            "SKIP_CLEAN" => Some(OnUnfinished::SkipClean),
            _ => None,
        }
    }
}

impl Default for OnUnfinished {
    fn default() -> Self {
        OnUnfinished::QueueDebt
    }
}

/// §1.1 timing anchor basis (v2). `UNANCHORED` = anytime during the open
/// day; `CLOCK` = local wall time; `AFTER_WAKE` / `WIND_DOWN` = offset from
/// the rolling day's `started_at` (WIND_DOWN with null offset is a Today-UI
/// grouping only — R6 in docs/TK-V2-REVIEW.md).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum AnchorBasis {
    Unanchored,
    Clock,
    AfterWake,
    WindDown,
}

impl AnchorBasis {
    pub fn as_str(&self) -> &'static str {
        match self {
            AnchorBasis::Unanchored => "UNANCHORED",
            AnchorBasis::Clock => "CLOCK",
            AnchorBasis::AfterWake => "AFTER_WAKE",
            AnchorBasis::WindDown => "WIND_DOWN",
        }
    }
    pub fn parse(s: &str) -> Option<Self> {
        match s {
            "UNANCHORED" => Some(AnchorBasis::Unanchored),
            "CLOCK" => Some(AnchorBasis::Clock),
            "AFTER_WAKE" => Some(AnchorBasis::AfterWake),
            "WIND_DOWN" => Some(AnchorBasis::WindDown),
            _ => None,
        }
    }
}

impl Default for AnchorBasis {
    fn default() -> Self {
        AnchorBasis::Unanchored
    }
}

/// §0.5 `duration_mode`. `TIMED` counts against `planned_seconds`;
/// `OPEN_ENDED` counts up with no target; `INSTANT` is cue/check-off only.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum DurationMode {
    Timed,
    OpenEnded,
    Instant,
}

impl DurationMode {
    pub fn as_str(&self) -> &'static str {
        match self {
            DurationMode::Timed => "TIMED",
            DurationMode::OpenEnded => "OPEN_ENDED",
            DurationMode::Instant => "INSTANT",
        }
    }
    pub fn parse(s: &str) -> Option<Self> {
        match s {
            "TIMED" => Some(DurationMode::Timed),
            "OPEN_ENDED" => Some(DurationMode::OpenEnded),
            "INSTANT" => Some(DurationMode::Instant),
            _ => None,
        }
    }
}

/// §1.1 recurrence kinds (v2).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum RoutineKind {
    Weekly,
    EveryNDays,
}

impl RoutineKind {
    pub fn as_str(&self) -> &'static str {
        match self {
            RoutineKind::Weekly => "WEEKLY",
            RoutineKind::EveryNDays => "EVERY_N_DAYS",
        }
    }
    pub fn parse(s: &str) -> Option<Self> {
        match s {
            "WEEKLY" => Some(RoutineKind::Weekly),
            "EVERY_N_DAYS" => Some(RoutineKind::EveryNDays),
            _ => None,
        }
    }
}

/// §1.1 `EVERY_N_DAYS` cadence: `FIXED_CADENCE` advances on materialization
/// (phase-preserving across offline gaps); `FROM_COMPLETION` advances only
/// on completion or explicit skip (R4).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum CadenceMode {
    FixedCadence,
    FromCompletion,
}

impl CadenceMode {
    pub fn as_str(&self) -> &'static str {
        match self {
            CadenceMode::FixedCadence => "FIXED_CADENCE",
            CadenceMode::FromCompletion => "FROM_COMPLETION",
        }
    }
    pub fn parse(s: &str) -> Option<Self> {
        match s {
            "FIXED_CADENCE" => Some(CadenceMode::FixedCadence),
            "FROM_COMPLETION" => Some(CadenceMode::FromCompletion),
            _ => None,
        }
    }
}

impl Default for CadenceMode {
    fn default() -> Self {
        CadenceMode::FromCompletion
    }
}

/// §1.2 `routine_instance.state` (v2).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum InstanceState {
    Upcoming,
    Started,
    Completed,
    Skipped,
}

impl InstanceState {
    pub fn as_str(&self) -> &'static str {
        match self {
            InstanceState::Upcoming => "UPCOMING",
            InstanceState::Started => "STARTED",
            InstanceState::Completed => "COMPLETED",
            InstanceState::Skipped => "SKIPPED",
        }
    }
    pub fn parse(s: &str) -> Option<Self> {
        match s {
            "UPCOMING" => Some(InstanceState::Upcoming),
            "STARTED" => Some(InstanceState::Started),
            "COMPLETED" => Some(InstanceState::Completed),
            "SKIPPED" => Some(InstanceState::Skipped),
            _ => None,
        }
    }
}

// ---------------------------------------------------------------------------
// v2 (TK-DESIGN-002 §1–§3) — entities
// ---------------------------------------------------------------------------

/// §1.2 `routine_template` (v2). Reusable definition that materializes a
/// [`RoutineInstance`] per matching day.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RoutineTemplate {
    pub id: String,
    /// 1–120 chars.
    pub title: String,
    pub kind: RoutineKind,
    /// 7-bit mask, `Mon=1 .. Sun=64`; required for WEEKLY.
    pub days_mask: Option<i64>,
    /// `1..=365`; required for EVERY_N_DAYS.
    pub interval_days: Option<i64>,
    pub cadence_mode: CadenceMode,
    /// Local date `YYYY-MM-DD`; required for EVERY_N_DAYS.
    pub next_due_date: Option<String>,
    pub anchor_basis: AnchorBasis,
    /// `HH:MM` local; used when `anchor_basis = CLOCK`.
    pub start_time_local: Option<String>,
    /// `HH:MM` local; optional end (cross-midnight span supported).
    pub end_time_local: Option<String>,
    /// Offset from `day.started_at` for AFTER_WAKE / WIND_DOWN (>= 0).
    pub wake_offset_seconds: Option<i64>,
    pub duration_mode: DurationMode,
    /// `None` for OPEN_ENDED/INSTANT; else >= 60.
    pub planned_seconds: Option<i64>,
    /// `None` inherits `settings.default_ping_interval` at materialization.
    pub ping_interval_seconds: Option<i64>,
    /// `None` inherits `settings.default_prewarn` at materialization.
    pub prewarn_seconds: Option<i64>,
    /// `0..=120`; `None` = default 10 when anchored.
    pub window_remind_minutes: Option<i64>,
    pub on_unfinished: OnUnfinished,
    pub preset_tag: Option<String>,
    pub enabled: bool,
    pub created_at: DateTime<Utc>,
}

/// §1.2 `routine_instance` (v2) — materialized per open Day. Self-contained
/// per R2 (docs/TK-V2-REVIEW.md): resolved `ping_interval_seconds`,
/// `prewarn_seconds` and `window_remind_minutes` are copied at
/// materialization so later template edits/deletes never change today's
/// behavior.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RoutineInstance {
    pub id: String,
    /// `None` after the template was deleted (history retained, R3).
    pub template_id: Option<String>,
    pub day_id: String,
    pub title: String,
    pub anchor_basis: AnchorBasis,
    /// Resolved UTC target; `None` for UNANCHORED / null-offset WIND_DOWN
    /// (R6) / INSTANT.
    pub target_start_at: Option<DateTime<Utc>>,
    pub start_time_local: Option<String>,
    pub end_time_local: Option<String>,
    pub duration_mode: DurationMode,
    pub planned_seconds: Option<i64>,
    /// Copied at materialization (R2).
    pub ping_interval_seconds: Option<i64>,
    /// Copied at materialization (R2).
    pub prewarn_seconds: Option<i64>,
    /// Copied at materialization (R2).
    pub window_remind_minutes: Option<i64>,
    pub on_unfinished: OnUnfinished,
    pub preset_tag: Option<String>,
    pub state: InstanceState,
    pub block_id: Option<String>,
    /// Dedup for `ROUTINE_WINDOW_APPROACHING` (§1.3).
    pub window_notified_at: Option<DateTime<Utc>>,
    pub created_at: DateTime<Utc>,
}

/// §2.2 `periodic_alert` (v2) — lightweight recurring nudge. `Done`/`Snooze`
/// re-arm; nothing ever closes it except disable/delete. The migrated v1
/// `recurring_check` row lives here too (id in `meta.legacy_alert_id`, R1).
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PeriodicAlert {
    pub id: String,
    /// 1–80 chars.
    pub label: String,
    /// 60–86400 s (v2 lowered floor; the legacy shim keeps 900–43200).
    pub interval_seconds: i64,
    /// Optional active window `HH:MM`..`HH:MM` local (wraps midnight).
    pub active_start_local: Option<String>,
    pub active_end_local: Option<String>,
    pub next_due_at: Option<DateTime<Utc>>,
    /// Non-null while an alert notice awaits ACK/SNOOZE (never stacks).
    pub pending_since: Option<DateTime<Utc>>,
    pub enabled: bool,
    pub last_ack_at: Option<DateTime<Utc>>,
    pub created_at: DateTime<Utc>,
}

/// §3.2 `checklist_item` (v2). Optional memory aid; never a completion
/// gate (P6).
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ChecklistItem {
    pub id: String,
    pub parent_kind: ChecklistParent,
    pub parent_id: String,
    /// 1–120 chars.
    pub label: String,
    /// `RECURRING` copies on materialization; `ONE_OFF` moves (template →
    /// next instance) and defaults on blocks/obligations/instances.
    pub scope: ChecklistScope,
    pub checked: bool,
    pub sort_order: i64,
    pub created_at: DateTime<Utc>,
}

/// §3.2 parent kinds (v2).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum ChecklistParent {
    RoutineTemplate,
    RoutineInstance,
    Block,
    Obligation,
}

impl ChecklistParent {
    pub fn as_str(&self) -> &'static str {
        match self {
            ChecklistParent::RoutineTemplate => "ROUTINE_TEMPLATE",
            ChecklistParent::RoutineInstance => "ROUTINE_INSTANCE",
            ChecklistParent::Block => "BLOCK",
            ChecklistParent::Obligation => "OBLIGATION",
        }
    }
    pub fn parse(s: &str) -> Option<Self> {
        match s {
            "ROUTINE_TEMPLATE" => Some(ChecklistParent::RoutineTemplate),
            "ROUTINE_INSTANCE" => Some(ChecklistParent::RoutineInstance),
            "BLOCK" => Some(ChecklistParent::Block),
            "OBLIGATION" => Some(ChecklistParent::Obligation),
            _ => None,
        }
    }
}

/// §3.2 checklist scopes (v2).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum ChecklistScope {
    Recurring,
    OneOff,
}

impl ChecklistScope {
    pub fn as_str(&self) -> &'static str {
        match self {
            ChecklistScope::Recurring => "RECURRING",
            ChecklistScope::OneOff => "ONE_OFF",
        }
    }
    pub fn parse(s: &str) -> Option<Self> {
        match s {
            "RECURRING" => Some(ChecklistScope::Recurring),
            "ONE_OFF" => Some(ChecklistScope::OneOff),
            _ => None,
        }
    }
}

impl Default for ChecklistScope {
    fn default() -> Self {
        ChecklistScope::OneOff
    }
}
