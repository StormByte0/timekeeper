//! Public API types shared by the engine, shell, CLI and tests — spec §10.
//!
//! * [`IntentEnvelope`] — the versioned, idempotent intent wrapper every
//!   surface must use (§10).
//! * [`SurfaceEvent`] — engine-to-surface push (§10.2), drained from the
//!   engine outbox after every dispatch/tick.
//! * [`StateSnapshot`] — the §10.3 snapshot with computed `elapsed_live`,
//!   `remaining_seconds` and an `as_of_ts` anchor so surfaces never render a
//!   stale checkpoint.

use crate::model::{
    AnchorBasis, Block, BlockState, CadenceMode, ChecklistItem, ChecklistParent, ChecklistScope,
    Day, DayStatus, DurationMode, InstanceState, OnUnfinished, Obligation, PeriodicAlert,
    RoutineInstance, RoutineKind, RoutineTemplate,
};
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
    /// `None` = untimed (v2 §2.1): UI hides remaining/overtime text.
    pub planned_seconds: Option<i64>,
    /// Computed live value (§3.2) — never the stale checkpoint.
    pub elapsed_live: i64,
    /// `max(0, planned − elapsed_live)`; `None` for untimed blocks.
    pub remaining_seconds: Option<i64>,
    /// v2 §2.3: debt trait (SKIP_CLEAN never creates obligations).
    pub on_unfinished: OnUnfinished,
    /// v2 §2.3: UI preset tag ("task"/"leisure"/"routine"/"custom").
    pub preset_tag: Option<String>,
    /// v2 §3.3: inline checklist (memory aid, never a gate).
    pub checklist: Vec<ChecklistItemView>,
    pub ping_interval_seconds: i64,
    pub prewarn_seconds: i64,
    /// Seconds until the next scheduled ping (from the snapshot anchor),
    /// when a deadline is scheduled.
    pub next_ping_in_seconds: Option<i64>,
    pub ping_outstanding: bool,
    pub overtime_started: bool,
    pub auto_paused: bool,
    /// v2 §3.3: the obligation this block was scheduled from, if any
    /// (lineage marker for the UI).
    pub source_obligation_id: Option<String>,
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
    /// `None` = untimed queue item (v2 §2.1).
    pub remaining_seconds: Option<i64>,
    pub remaining_minutes: Option<i64>,
    pub postpone_count: i64,
    pub state: crate::model::ObligationState,
    /// v2 §4.1: UI preset tag.
    pub preset_tag: Option<String>,
    /// v2 §3.3: inline checklist traveling with the obligation.
    pub checklist: Vec<ChecklistItemView>,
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

// ---------------------------------------------------------------------------
// v2 views (TK-DESIGN-002 §5.2 snapshot extension)
// ---------------------------------------------------------------------------

/// §3.2 checklist item view.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ChecklistItemView {
    pub id: String,
    pub label: String,
    pub checked: bool,
    pub scope: ChecklistScope,
    pub sort_order: i64,
}

/// §2.2 `periodic_alert` view (includes `pending_since` so Today and the
/// pill can render active notices with Done/Snooze).
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AlertView {
    pub id: String,
    pub label: String,
    pub interval_seconds: i64,
    pub active_start_local: Option<String>,
    pub active_end_local: Option<String>,
    pub next_due_at: Option<DateTime<Utc>>,
    pub pending_since: Option<DateTime<Utc>>,
    pub enabled: bool,
    pub last_ack_at: Option<DateTime<Utc>>,
    /// True for the migrated v1 recurring-check row (deprecated shims).
    pub legacy: bool,
}

/// §1.2 `routine_instance` view for `routines_today`.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RoutineInstanceView {
    pub id: String,
    pub template_id: Option<String>,
    pub title: String,
    pub anchor_basis: AnchorBasis,
    pub target_start_at: Option<DateTime<Utc>>,
    pub start_time_local: Option<String>,
    pub end_time_local: Option<String>,
    pub duration_mode: DurationMode,
    pub planned_seconds: Option<i64>,
    pub on_unfinished: OnUnfinished,
    pub preset_tag: Option<String>,
    pub state: InstanceState,
    pub block_id: Option<String>,
    /// §5.2: embedded checklist items.
    pub checklist: Vec<ChecklistItemView>,
    /// Copied at materialization (R2) — powers the countdown.
    pub window_remind_minutes: Option<i64>,
}

/// §1.2 `routine_template` view for `routine_templates` (embeds RECURRING
/// and queued ONE_OFF checklist items).
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RoutineTemplateView {
    pub id: String,
    pub title: String,
    pub kind: RoutineKind,
    pub days_mask: Option<i64>,
    pub interval_days: Option<i64>,
    pub cadence_mode: CadenceMode,
    pub next_due_date: Option<String>,
    pub anchor_basis: AnchorBasis,
    pub start_time_local: Option<String>,
    pub end_time_local: Option<String>,
    pub wake_offset_seconds: Option<i64>,
    pub duration_mode: DurationMode,
    pub planned_seconds: Option<i64>,
    pub ping_interval_seconds: Option<i64>,
    pub prewarn_seconds: Option<i64>,
    pub window_remind_minutes: Option<i64>,
    pub on_unfinished: OnUnfinished,
    pub preset_tag: Option<String>,
    pub enabled: bool,
    /// §5.2: embedded RECURRING + queued ONE_OFF items.
    pub checklist: Vec<ChecklistItemView>,
}

/// Full state snapshot (§10.3 + v2 §5.2): day, live block,
/// floating/parked obligations, outstanding prompt/ping, quiet mode,
/// recurring check (deprecated legacy view), today's routine instances,
/// routine templates, periodic alerts, day stats.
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
    /// Deprecated legacy view over the migrated v1 recurring-check row
    /// (kept for v1 surface compatibility, R1).
    pub recurring_check: Option<RecurringCheckView>,
    /// v2 §5.2: ordered instances for the open Day (windowed first).
    pub routines_today: Vec<RoutineInstanceView>,
    /// v2 §5.2: all templates with embedded checklists.
    pub routine_templates: Vec<RoutineTemplateView>,
    /// v2 §5.2: all alerts (pending ones first so surfaces can badge).
    pub alerts: Vec<AlertView>,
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
    /// `None` = untimed block (v2 §2.1); else `>= 60` at intent level.
    pub planned_seconds: Option<i64>,
    pub ping_interval_seconds: Option<i64>,
    pub prewarn_seconds: Option<i64>,
    /// v2 §2.3: default `QUEUE_DEBT`.
    #[serde(default)]
    pub on_unfinished: Option<OnUnfinished>,
    /// v2 §2.3: optional UI preset tag.
    #[serde(default)]
    pub preset_tag: Option<String>,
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

// ---------------------------------------------------------------------------
// v2 intent payloads (TK-DESIGN-002 §5.2)
// ---------------------------------------------------------------------------

/// `CREATE_OBLIGATION` — anytime queue capture (§4.1). Never blocked by a
/// busy slot or the triage gate.
#[derive(Debug, Clone, Deserialize)]
pub struct CreateObligationPayload {
    pub title: String,
    /// `None` = untimed queue item (§2.1).
    #[serde(default)]
    pub planned_seconds: Option<i64>,
    #[serde(default)]
    pub preset_tag: Option<String>,
}

/// `UPDATE_OBLIGATION` — title and/or target duration edit (§2.1/§4.1).
/// `remaining_seconds`: absent = unchanged; `null` = make untimed; value =
/// new target (`>= 60` when timed).
#[derive(Debug, Clone, Deserialize)]
pub struct UpdateObligationPayload {
    pub obligation_id: String,
    #[serde(default)]
    pub title: Option<String>,
    #[serde(default)]
    pub remaining_seconds: Option<Option<i64>>,
}

/// `EXTEND_BLOCK` — quick-extend (§4.1): `+delta` onto planned_seconds.
#[derive(Debug, Clone, Deserialize)]
pub struct ExtendBlockPayload {
    pub block_id: String,
    /// 60..=14400.
    pub delta_seconds: i64,
}

/// `CREATE_ROUTINE` — §1.2 / §5.2. Nullable fields default per §1.2.
#[derive(Debug, Clone, Deserialize)]
pub struct CreateRoutinePayload {
    pub title: String,
    pub kind: RoutineKind,
    #[serde(default)]
    pub days_mask: Option<i64>,
    #[serde(default)]
    pub interval_days: Option<i64>,
    #[serde(default)]
    pub cadence_mode: Option<CadenceMode>,
    #[serde(default)]
    pub next_due_date: Option<String>,
    #[serde(default)]
    pub anchor_basis: Option<AnchorBasis>,
    #[serde(default)]
    pub start_time_local: Option<String>,
    #[serde(default)]
    pub end_time_local: Option<String>,
    #[serde(default)]
    pub wake_offset_seconds: Option<i64>,
    #[serde(default)]
    pub duration_mode: Option<DurationMode>,
    #[serde(default)]
    pub planned_seconds: Option<i64>,
    #[serde(default)]
    pub ping_interval_seconds: Option<i64>,
    #[serde(default)]
    pub prewarn_seconds: Option<i64>,
    #[serde(default)]
    pub window_remind_minutes: Option<i64>,
    #[serde(default)]
    pub on_unfinished: Option<OnUnfinished>,
    #[serde(default)]
    pub preset_tag: Option<String>,
    #[serde(default)]
    pub enabled: Option<bool>,
}

/// `UPDATE_ROUTINE` — §5.2. Double-`Option` fields distinguish "absent
/// (unchanged)" from "JSON null (clear the value)".
#[derive(Debug, Clone, Deserialize)]
pub struct UpdateRoutinePayload {
    pub template_id: String,
    #[serde(default)]
    pub title: Option<String>,
    #[serde(default)]
    pub kind: Option<RoutineKind>,
    #[serde(default)]
    pub days_mask: Option<Option<i64>>,
    #[serde(default)]
    pub interval_days: Option<Option<i64>>,
    #[serde(default)]
    pub cadence_mode: Option<CadenceMode>,
    #[serde(default)]
    pub next_due_date: Option<Option<String>>,
    #[serde(default)]
    pub anchor_basis: Option<AnchorBasis>,
    #[serde(default)]
    pub start_time_local: Option<Option<String>>,
    #[serde(default)]
    pub end_time_local: Option<Option<String>>,
    #[serde(default)]
    pub wake_offset_seconds: Option<Option<i64>>,
    #[serde(default)]
    pub duration_mode: Option<DurationMode>,
    #[serde(default)]
    pub planned_seconds: Option<Option<i64>>,
    #[serde(default)]
    pub ping_interval_seconds: Option<Option<i64>>,
    #[serde(default)]
    pub prewarn_seconds: Option<Option<i64>>,
    #[serde(default)]
    pub window_remind_minutes: Option<Option<i64>>,
    #[serde(default)]
    pub on_unfinished: Option<OnUnfinished>,
    #[serde(default)]
    pub preset_tag: Option<Option<String>>,
    #[serde(default)]
    pub enabled: Option<bool>,
}

#[derive(Debug, Clone, Deserialize)]
pub struct DeleteRoutinePayload {
    pub template_id: String,
}

/// `START_ROUTINE` — §1.3: creates + starts the linked block. Requires
/// `duration_mode != INSTANT`; `switch_if_occupied` resolves a busy slot
/// per §4.1.
#[derive(Debug, Clone, Deserialize)]
pub struct StartRoutinePayload {
    pub instance_id: String,
    #[serde(default)]
    pub switch_if_occupied: Option<bool>,
}

#[derive(Debug, Clone, Deserialize)]
pub struct CompleteRoutinePayload {
    pub instance_id: String,
}

#[derive(Debug, Clone, Deserialize)]
pub struct SkipRoutinePayload {
    pub instance_id: String,
}

/// `CREATE_ALERT` — §2.2. `interval_seconds` 60..=86400.
#[derive(Debug, Clone, Deserialize)]
pub struct CreateAlertPayload {
    pub label: String,
    pub interval_seconds: i64,
    #[serde(default)]
    pub active_start_local: Option<String>,
    #[serde(default)]
    pub active_end_local: Option<String>,
}

/// `UPDATE_ALERT` — §5.2. Double-`Option` for the nullable window fields.
#[derive(Debug, Clone, Deserialize)]
pub struct UpdateAlertPayload {
    pub alert_id: String,
    #[serde(default)]
    pub label: Option<String>,
    #[serde(default)]
    pub interval_seconds: Option<i64>,
    #[serde(default)]
    pub enabled: Option<bool>,
    #[serde(default)]
    pub active_start_local: Option<Option<String>>,
    #[serde(default)]
    pub active_end_local: Option<Option<String>>,
}

#[derive(Debug, Clone, Deserialize)]
pub struct DeleteAlertPayload {
    pub alert_id: String,
}

#[derive(Debug, Clone, Deserialize)]
pub struct AckAlertPayload {
    pub alert_id: String,
}

/// `SNOOZE_ALERT` — §2.2: `seconds` default 300, range 60..=3600.
#[derive(Debug, Clone, Deserialize)]
pub struct SnoozeAlertPayload {
    pub alert_id: String,
    #[serde(default)]
    pub seconds: Option<i64>,
}

/// `ADD_CHECKLIST_ITEM` — §3.3. `scope` defaults `ONE_OFF`; `RECURRING` is
/// valid only on `ROUTINE_TEMPLATE` (enforced at intent level).
#[derive(Debug, Clone, Deserialize)]
pub struct AddChecklistItemPayload {
    pub parent_kind: ChecklistParent,
    pub parent_id: String,
    pub label: String,
    #[serde(default)]
    pub scope: Option<ChecklistScope>,
}

#[derive(Debug, Clone, Deserialize)]
pub struct ToggleChecklistItemPayload {
    pub item_id: String,
    pub checked: bool,
}

#[derive(Debug, Clone, Deserialize)]
pub struct DeleteChecklistItemPayload {
    pub item_id: String,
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
    checklist: Vec<ChecklistItemView>,
) -> BlockView {
    let next_ping_in = block.next_ping_boottime.map(|d| (d - now_boottime).max(0));
    BlockView {
        id: block.id.clone(),
        title: block.title.clone(),
        state: block.state,
        planned_seconds: block.planned_seconds,
        elapsed_live,
        remaining_seconds: block.remaining_seconds(elapsed_live),
        on_unfinished: block.on_unfinished,
        preset_tag: block.preset_tag.clone(),
        checklist,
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
        source_obligation_id: block.source_obligation_id.clone(),
    }
}

pub fn obligation_view(o: &Obligation, checklist: Vec<ChecklistItemView>) -> ObligationView {
    ObligationView {
        id: o.id.clone(),
        title: o.title.clone(),
        remaining_seconds: o.remaining_seconds,
        remaining_minutes: o.remaining_seconds.map(|s| s / 60),
        postpone_count: o.postpone_count,
        state: o.state,
        preset_tag: o.preset_tag.clone(),
        checklist,
        repetition_flag: o.postpone_count >= 4,
    }
}

/// Legacy v1 view over the migrated recurring-check row (R1): keeps the
/// §3.6 surface contract alive while the row itself lives in
/// `periodic_alert` under `meta.legacy_alert_id`.
pub fn recurring_view(alert: &PeriodicAlert) -> RecurringCheckView {
    RecurringCheckView {
        label: alert.label.clone(),
        interval_seconds: alert.interval_seconds,
        enabled: alert.enabled,
        next_due_at: alert.next_due_at,
        notice_pending: alert.pending_since.is_some(),
    }
}

// ---------------------------------------------------------------------------
// v2 view builders
// ---------------------------------------------------------------------------

pub fn checklist_item_view(i: &ChecklistItem) -> ChecklistItemView {
    ChecklistItemView {
        id: i.id.clone(),
        label: i.label.clone(),
        checked: i.checked,
        scope: i.scope,
        sort_order: i.sort_order,
    }
}

pub fn alert_view(a: &PeriodicAlert, legacy: bool) -> AlertView {
    AlertView {
        id: a.id.clone(),
        label: a.label.clone(),
        interval_seconds: a.interval_seconds,
        active_start_local: a.active_start_local.clone(),
        active_end_local: a.active_end_local.clone(),
        next_due_at: a.next_due_at,
        pending_since: a.pending_since,
        enabled: a.enabled,
        last_ack_at: a.last_ack_at,
        legacy,
    }
}

pub fn routine_instance_view(
    i: &RoutineInstance,
    checklist: Vec<ChecklistItemView>,
) -> RoutineInstanceView {
    RoutineInstanceView {
        id: i.id.clone(),
        template_id: i.template_id.clone(),
        title: i.title.clone(),
        anchor_basis: i.anchor_basis,
        target_start_at: i.target_start_at,
        start_time_local: i.start_time_local.clone(),
        end_time_local: i.end_time_local.clone(),
        duration_mode: i.duration_mode,
        planned_seconds: i.planned_seconds,
        on_unfinished: i.on_unfinished,
        preset_tag: i.preset_tag.clone(),
        state: i.state,
        block_id: i.block_id.clone(),
        checklist,
        window_remind_minutes: i.window_remind_minutes,
    }
}

pub fn routine_template_view(
    t: &RoutineTemplate,
    checklist: Vec<ChecklistItemView>,
) -> RoutineTemplateView {
    RoutineTemplateView {
        id: t.id.clone(),
        title: t.title.clone(),
        kind: t.kind,
        days_mask: t.days_mask,
        interval_days: t.interval_days,
        cadence_mode: t.cadence_mode,
        next_due_date: t.next_due_date.clone(),
        anchor_basis: t.anchor_basis,
        start_time_local: t.start_time_local.clone(),
        end_time_local: t.end_time_local.clone(),
        wake_offset_seconds: t.wake_offset_seconds,
        duration_mode: t.duration_mode,
        planned_seconds: t.planned_seconds,
        ping_interval_seconds: t.ping_interval_seconds,
        prewarn_seconds: t.prewarn_seconds,
        window_remind_minutes: t.window_remind_minutes,
        on_unfinished: t.on_unfinished,
        preset_tag: t.preset_tag.clone(),
        enabled: t.enabled,
        checklist,
    }
}
