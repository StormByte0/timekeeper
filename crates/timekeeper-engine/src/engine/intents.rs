//! Intent handlers — TK-DESIGN-001 §10.1, with the exhaustive
//! `BlockState × Intent` acceptance matrix of §14.2 enforced.
//!
//! Every handler runs *inside* the dispatch transaction opened by
//! `Engine::dispatch`; they persist through `persist_*` and log through
//! `emit` but never open nested transactions.

use super::Engine;
use crate::api::*;
use crate::error::*;
use crate::model::*;
use crate::settings::ping_interval_bounds;
use serde_json::{json, Value};

impl Engine {
    pub(crate) fn handle_intent(&mut self, intent: &IntentEnvelope) -> EngineResult<Value> {
        match intent.name.as_str() {
            "WAKE" => self.wake(),
            "SLEEP" => self.sleep_day(),
            "CREATE_BLOCK" => self.create_block(intent.payload_as::<CreateBlockPayload>()?),
            "START_BLOCK" => self.start_block(intent.payload_as::<StartBlockPayload>()?),
            "PAUSE" => self.pause(),
            "RESUME" => self.resume(),
            "CLAIM_IDLE" => self.claim_idle(),
            "KEEP_PAUSED" => self.keep_paused(),
            "COMPLETE" => self.complete(),
            "DROP" => self.drop_block(),
            "POSTPONE" => self.postpone(),
            "SNOOZE" => self.snooze(intent.payload_as::<SnoozePayload>()?),
            "STILL_ON_IT" => self.still_on_it(),
            "SCHEDULE_OBLIGATION" => {
                self.schedule_obligation(intent.payload_as::<ObligationIdPayload>()?)
            }
            "SHRINK_OBLIGATION" => self.shrink_obligation(intent.payload_as::<ShrinkPayload>()?),
            "DROP_OBLIGATION" => self.drop_obligation(intent.payload_as::<ObligationIdPayload>()?),
            "PROMOTE_OBLIGATION" => {
                self.promote_obligation(intent.payload_as::<ObligationIdPayload>()?)
            }
            // ---- v2 (TK-DESIGN-002 §5.2) ------------------------------------
            "CREATE_OBLIGATION" => {
                self.create_obligation(intent.payload_as::<CreateObligationPayload>()?)
            }
            "UPDATE_OBLIGATION" => {
                self.update_obligation(intent.payload_as::<UpdateObligationPayload>()?)
            }
            "CREATE_AND_START_BLOCK" => {
                self.create_and_start_block(intent.payload_as::<CreateBlockPayload>()?)
            }
            "SWITCH_TO_BLOCK" => self.switch_to_block(intent.payload_as::<CreateBlockPayload>()?),
            "SWITCH_TO_OBLIGATION" => {
                self.switch_to_obligation(intent.payload_as::<ObligationIdPayload>()?)
            }
            "EXTEND_BLOCK" => self.extend_block(intent.payload_as::<ExtendBlockPayload>()?),
            "CREATE_ROUTINE" => self.create_routine(intent.payload_as::<CreateRoutinePayload>()?),
            "UPDATE_ROUTINE" => self.update_routine(intent.payload_as::<UpdateRoutinePayload>()?),
            "DELETE_ROUTINE" => self.delete_routine(intent.payload_as::<DeleteRoutinePayload>()?),
            "START_ROUTINE" => self.start_routine(intent.payload_as::<StartRoutinePayload>()?),
            "COMPLETE_ROUTINE" => {
                self.complete_routine(intent.payload_as::<CompleteRoutinePayload>()?)
            }
            "SKIP_ROUTINE" => self.skip_routine(intent.payload_as::<SkipRoutinePayload>()?),
            "CREATE_ALERT" => self.create_alert(intent.payload_as::<CreateAlertPayload>()?),
            "UPDATE_ALERT" => self.update_alert(intent.payload_as::<UpdateAlertPayload>()?),
            "DELETE_ALERT" => self.delete_alert(intent.payload_as::<DeleteAlertPayload>()?),
            "ACK_ALERT" => self.ack_alert(intent.payload_as::<AckAlertPayload>()?),
            "SNOOZE_ALERT" => self.snooze_alert(intent.payload_as::<SnoozeAlertPayload>()?),
            "ADD_CHECKLIST_ITEM" => {
                self.add_checklist_item(intent.payload_as::<AddChecklistItemPayload>()?)
            }
            "TOGGLE_CHECKLIST_ITEM" => self
                .toggle_checklist_item(intent.payload_as::<ToggleChecklistItemPayload>()?),
            "DELETE_CHECKLIST_ITEM" => self
                .delete_checklist_item(intent.payload_as::<DeleteChecklistItemPayload>()?),
            "TRIAGE_DISPOSE" => self.triage_dispose(intent.payload_as::<TriageDisposePayload>()?),
            "DEFER_TRIAGE" => self.defer_triage(),
            "SET_QUIET_MODE" => self.set_quiet_mode(intent.payload_as::<QuietModePayload>()?),
            "SET_RECURRING_CHECK" => {
                self.set_recurring_check(intent.payload_as::<RecurringCheckPayload>()?)
            }
            "ACK_RECURRING_CHECK" => self.ack_recurring_check(),
            "SET_SETTING" => self.set_setting(intent.payload_as::<SettingPayload>()?),
            // Surface visibility is a shell concern; the engine acknowledges
            // so the intent surface stays uniform (§10.1).
            "SHOW_SURFACE" | "HIDE_SURFACE" => Ok(json!({"acknowledged": true})),
            "QUIT" => self.quit_stamp(),
            other => Err(invalid_payload(format!("unknown intent: {other}"))),
        }
    }

    // =====================================================================
    // Day lifecycle (§7)
    // =====================================================================

    /// `WAKE` — §7.1. No day may be creatable while one is OPEN.
    fn wake(&mut self) -> EngineResult<Value> {
        if self.day.is_some() {
            return Err(precondition_failed("a day is already OPEN"));
        }
        let now = self.now_wall();
        let day = Day {
            id: uuid::Uuid::new_v4().to_string(),
            started_at: now,
            ended_at: None,
            status: DayStatus::Open,
            triage_completed_at: None,
            triage_deferred_at: None,
            triage_deferred: false,
        };
        let day_id = day.id.clone();
        self.store.insert_day(&day)?;
        self.day = Some(day.clone());
        self.emit(
            ev::DAY_STARTED,
            Some(&day.id),
            json!({"started_at": day.started_at}),
        )?;

        // §3.6 / v2 §2.2: re-anchor enabled alerts on WAKE (overnight time
        // never triggers a flood of stale alerts) and clear stale notices.
        // For the migrated v1 recurring-check row this is exactly the old
        // §3.6 behavior (R1).
        self.reanchor_alerts_on_wake();

        // v2 §1.3: materialize routine instances for the new Day.
        self.materialize_routines_for_day(&day)?;

        // §6.8 triage evaluation on wake.
        if self.triage_required() {
            // Surface-only event (§10.2 TRIAGE_REQUIRED; no §3.4 log type).
            self.emit_surface("TRIAGE_REQUIRED", json!({"day_id": day.id}));
        } else {
            let mut d = day.clone();
            d.triage_completed_at = Some(now);
            self.persist_day(&d)?;
            self.day = Some(d.clone());
            self.emit(
                ev::TRIAGE_COMPLETED,
                Some(&d.id),
                json!({"reason": "empty"}),
            )?;
        }
        // §11: best-effort WAL checkpoint on day transitions.
        self.store.wal_checkpoint();
        Ok(json!({"day_id": day_id}))
    }

    /// `SLEEP` — §7.1. Resolves every non-terminal block before closing.
    fn sleep_day(&mut self) -> EngineResult<Value> {
        let mut day = self.require_open_day()?;

        if let Some(mut b) = self.block.take() {
            match b.state {
                BlockState::Pending => {
                    // §7.1 + §13.15: DROPPED; source obligation reverts
                    // (§6.10 From PENDING); no new obligation.
                    self.resolve_lineage(&b, LineageKind::Revert)?;
                    self.finish_terminal(&mut b, BlockState::Dropped)?;
                    self.persist_block(&b)?;
                    self.emit(
                        ev::BLOCK_DROPPED,
                        Some(&b.id),
                        json!({"reason": "sleep_pending"}),
                    )?;
                }
                BlockState::Active | BlockState::Paused | BlockState::PendingReentry => {
                    if b.state == BlockState::Active && b.ping_outstanding {
                        self.emit(
                            ev::PING_RESPONDED,
                            Some(&b.id),
                            json!({"disposition": "postpone", "auto": true, "reason": "sleep"}),
                        )?;
                        b.ping_outstanding = false;
                        self.ping_response_deadline = None;
                    }
                    let elapsed_now = self.elapsed_live();
                    if b.state == BlockState::Active {
                        // Exit stamp (see DEVIATIONS.md: exit heartbeats).
                        self.stamp_heartbeat(&mut b, super::HbCase::Live);
                    }
                    // v2 §2.3: SKIP_CLEAN resolves the block with ZERO debt —
                    // the honest POSTPONED state, never an obligation.
                    let skip_clean = b.on_unfinished == OnUnfinished::SkipClean;
                    let remaining = b.remaining_seconds(elapsed_now);
                    if skip_clean {
                        self.resolve_lineage(&b, LineageKind::Supersede)?;
                        self.finish_terminal(&mut b, BlockState::Postponed)?;
                        self.persist_block(&b)?;
                        self.emit(
                            ev::BLOCK_POSTPONED,
                            Some(&b.id),
                            json!({"reason": "sleep_skip_clean", "remaining_seconds": remaining}),
                        )?;
                    } else {
                        // QUEUE_DEBT: untimed (remaining = null) queues an
                        // untimed obligation (§2.1 — never drops via
                        // min_chunk); timed drops below min_chunk (§7.1).
                        let queue = match remaining {
                            None => true,
                            Some(r) => r >= self.settings.min_chunk,
                        };
                        if queue {
                            self.create_obligation_from_block(&b, elapsed_now)?;
                            self.resolve_lineage(&b, LineageKind::Supersede)?;
                            self.finish_terminal(&mut b, BlockState::Postponed)?;
                            self.persist_block(&b)?;
                            self.emit(
                                ev::BLOCK_POSTPONED,
                                Some(&b.id),
                                json!({"remaining_seconds": remaining, "reason": "sleep"}),
                            )?;
                        } else {
                            self.resolve_lineage(&b, LineageKind::Supersede)?;
                            self.finish_terminal(&mut b, BlockState::Dropped)?;
                            self.persist_block(&b)?;
                            self.emit(
                                ev::BLOCK_DROPPED,
                                Some(&b.id),
                                json!({"reason": "sleep_below_min_chunk"}),
                            )?;
                        }
                    }
                }
                _ => unreachable!("terminal states cannot occupy the slot"),
            }
        }

        // v2 §1.3: shame-free skip at day end — every unstarted UPCOMING
        // instance resolves silently; QUEUE_DEBT instances convert into a
        // FLOATING/PARKED obligation instead (for the next day's triage).
        self.resolve_upcoming_routines_at_sleep(&day)?;

        // v2 §2.2: clear alert notices at SLEEP.
        self.clear_alert_pending();

        let now = self.now_wall();
        day.ended_at = Some(now);
        day.status = DayStatus::Closed;
        day.triage_deferred_at = None;
        self.persist_day(&day)?;
        self.emit(ev::DAY_ENDED, Some(&day.id), json!({"ended_at": now}))?;
        self.day = None;
        self.store.wal_checkpoint();
        Ok(json!({"ended": true}))
    }

    // =====================================================================
    // Block lifecycle (§4.2 matrix rows)
    // =====================================================================

    /// `CREATE_BLOCK` — matrix: `OK*` only in the NONE column (empty slot,
    /// open day, triage gate satisfied).
    fn create_block(&mut self, p: CreateBlockPayload) -> EngineResult<Value> {
        self.require_open_day()?;
        if self.block.is_some() {
            return Err(precondition_failed("a block already occupies the slot"));
        }
        if self.triage_gate_closed() {
            return Err(triage_required("day-start triage is open (§6.8)"));
        }
        let title = p.title.trim().to_string();
        if title.is_empty() || title.chars().count() > 120 {
            return Err(precondition_failed("title must be 1–120 characters"));
        }
        if let Some(planned) = p.planned_seconds {
            if planned < 60 {
                return Err(precondition_failed(format!(
                    "planned_seconds must be >= 60 when provided (got {planned})"
                )));
            }
        }
        let (lo, hi) = ping_interval_bounds();
        let interval = p
            .ping_interval_seconds
            .unwrap_or(self.settings.default_ping_interval);
        if !(lo..=hi).contains(&interval) {
            return Err(precondition_failed(format!(
                "ping_interval_seconds must be {lo}–{hi} (got {interval})"
            )));
        }
        let prewarn = p.prewarn_seconds.unwrap_or(self.settings.default_prewarn);
        if !(crate::settings::PREWARN_BOUNDS.0..=crate::settings::PREWARN_BOUNDS.1)
            .contains(&prewarn)
        {
            return Err(precondition_failed(format!(
                "prewarn_seconds must be 0–600 (got {prewarn})"
            )));
        }
        if prewarn >= interval {
            return Err(precondition_failed(format!(
                "resolved prewarn_seconds ({prewarn}) must be < resolved ping_interval_seconds ({interval})"
            )));
        }
        let day = self.day.clone().unwrap();
        let now = self.now_wall();
        let b = Block {
            id: uuid::Uuid::new_v4().to_string(),
            day_id: day.id,
            title,
            planned_seconds: p.planned_seconds,
            on_unfinished: p.on_unfinished.unwrap_or(OnUnfinished::QueueDebt),
            preset_tag: p.preset_tag,
            elapsed_seconds: 0,
            ping_interval_seconds: interval,
            prewarn_seconds: prewarn,
            next_ping_at: None,
            next_ping_boottime: None,
            remaining_ping_seconds: None,
            ping_outstanding: false,
            ping_emitted_at: None,
            prewarn_emitted_for_ping_boottime: None,
            ping_attempts: 0,
            auto_paused: false,
            pending_idle_span_seconds: None,
            idle_since: None,
            idle_since_boottime: None,
            overtime_started: false,
            last_heartbeat_ts: None,
            last_heartbeat_boottime: None,
            last_heartbeat_boot_id: None,
            elapsed_at_heartbeat: None,
            state: BlockState::Pending,
            created_at: now,
            started_at: None,
            ended_at: None,
            postpone_count: 0,
            source_obligation_id: None,
        };
        self.store.insert_block(&b)?;
        self.block = Some(b.clone());
        self.emit(
            ev::BLOCK_CREATED,
            Some(&b.id),
            json!({"title": b.title, "planned_seconds": b.planned_seconds,
                   "on_unfinished": b.on_unfinished.as_str(), "preset_tag": b.preset_tag}),
        )?;
        Ok(json!({"block_id": b.id}))
    }

    /// `START_BLOCK` — matrix: `E_NOT_FOUND` / `OK*` / `E_INVALID_STATE`.
    fn start_block(&mut self, p: StartBlockPayload) -> EngineResult<Value> {
        let Some(mut b) = self.store.block_by_id(&p.block_id)? else {
            return Err(not_found(format!("block {} not found", p.block_id)));
        };
        if b.state != BlockState::Pending {
            return Err(invalid_state(format!(
                "START_BLOCK requires PENDING (got {})",
                b.state.as_str()
            )));
        }
        if self.triage_gate_closed() {
            return Err(triage_required("day-start triage is open (§6.8)"));
        }
        let now = self.now_wall();
        b.started_at = Some(now);
        b.overtime_started = false;
        b.state = BlockState::Active;
        let interval = b.ping_interval_seconds;
        self.set_ping_deadline(&mut b, interval)?;
        self.stamp_heartbeat(&mut b, super::HbCase::Entry);
        self.persist_block(&b)?;
        self.block = Some(b.clone());
        self.emit(ev::BLOCK_STARTED, Some(&b.id), json!({"started_at": now}))?;
        Ok(json!({"started": true}))
    }

    /// `PAUSE` — matrix: OK from ACTIVE (ping or not), error elsewhere.
    fn pause(&mut self) -> EngineResult<Value> {
        let mut b = self.require_slot_block()?;
        if b.state != BlockState::Active {
            return Err(invalid_state(format!(
                "PAUSE requires ACTIVE (got {})",
                b.state.as_str()
            )));
        }
        if b.ping_outstanding {
            self.emit(
                ev::PING_RESPONDED,
                Some(&b.id),
                json!({"disposition": "pause", "auto": false}),
            )?;
            b.ping_outstanding = false;
            self.ping_response_deadline = None;
        }
        // Freeze the ping countdown (§4.2): `max(0, next_ping_mono − now)`.
        b.remaining_ping_seconds = self
            .next_ping_mono
            .map(|np| (np - self.now_boottime()).max(0));
        self.clear_ping_deadline(&mut b);
        // Exit stamp (DEVIATIONS.md: persisted elapsed is exact at exit).
        self.stamp_heartbeat(&mut b, super::HbCase::Live);
        b.state = BlockState::Paused;
        b.auto_paused = false;
        self.persist_block(&b)?;
        self.block = Some(b.clone());
        self.emit(ev::BLOCK_PAUSED, Some(&b.id), json!({"reason": "manual"}))?;
        Ok(json!({"paused": true}))
    }

    /// `RESUME` — matrix: OK from both PAUSED columns; §4.3 re-entry window.
    fn resume(&mut self) -> EngineResult<Value> {
        let mut b = self.require_slot_block()?;
        if b.state != BlockState::Paused {
            return Err(invalid_state(format!(
                "RESUME requires PAUSED (got {})",
                b.state.as_str()
            )));
        }
        let rem_ping = b.remaining_ping_seconds.unwrap_or(b.ping_interval_seconds);
        let delay = self
            .settings
            .reentry_grace_seconds
            .max(rem_ping.min(b.ping_interval_seconds));
        b.remaining_ping_seconds = None;
        b.pending_idle_span_seconds = None;
        b.auto_paused = false;
        self.clear_idle_anchors(&mut b);
        self.presence = 0;
        self.presence_anchor = None;
        b.state = BlockState::Active;
        self.set_ping_deadline(&mut b, delay)?;
        self.stamp_heartbeat(&mut b, super::HbCase::Entry);
        self.persist_block(&b)?;
        self.block = Some(b.clone());
        self.emit(
            ev::BLOCK_RESUMED,
            Some(&b.id),
            json!({"ping_delay_seconds": delay}),
        )?;
        Ok(json!({"resumed": true, "ping_delay_seconds": delay}))
    }

    /// `CLAIM_IDLE` — matrix: OK† from PENDING_REENTRY; `E_IDLE_NOT_CLAIMABLE`
    /// from PAUSED(auto) and un-claimable spans.
    fn claim_idle(&mut self) -> EngineResult<Value> {
        let mut b = self.require_slot_block()?;
        match b.state {
            BlockState::PendingReentry => {
                let span = b
                    .pending_idle_span_seconds
                    .ok_or_else(|| idle_not_claimable("no return prompt is pending"))?;
                if span > self.settings.idle_autopause {
                    return Err(idle_not_claimable(format!(
                        "recorded idle span {span}s exceeds idle_autopause {}s",
                        self.settings.idle_autopause
                    )));
                }
                // §4.2 CLAIM_IDLE row: credit span + presence, reschedule
                // the ping-deadline triple per §4.3, re-enter ACTIVE.
                let presence_credited = self.presence;
                b.elapsed_seconds += span + presence_credited as i64;
                let rem = self
                    .next_ping_mono
                    .map(|np| (np - self.now_boottime()).max(0))
                    .unwrap_or(b.ping_interval_seconds);
                let delay = self
                    .settings
                    .reentry_grace_seconds
                    .max(rem.min(b.ping_interval_seconds));
                b.pending_idle_span_seconds = None;
                self.clear_idle_anchors(&mut b);
                self.presence = 0;
                self.presence_anchor = None;
                b.state = BlockState::Active;
                b.auto_paused = false;
                self.set_ping_deadline(&mut b, delay)?;
                self.stamp_heartbeat(&mut b, super::HbCase::Entry);
                self.persist_block(&b)?;
                self.emit(
                    ev::RETURN_PROMPT_ANSWERED,
                    Some(&b.id),
                    json!({"action": "claim_idle", "auto": false,
                           "idle_span_seconds": span,
                           "presence_seconds": presence_credited}),
                )?;
                self.block = Some(b.clone());
                self.emit(ev::BLOCK_RESUMED, Some(&b.id), json!({"via": "claim_idle"}))?;
                Ok(json!({"claimed": true, "credited_seconds": span + presence_credited as i64}))
            }
            BlockState::Paused if b.auto_paused => Err(idle_not_claimable(
                "block was auto-paused (idle span beyond idle_autopause)",
            )),
            other => Err(invalid_state(format!(
                "CLAIM_IDLE requires PENDING_REENTRY (got {})",
                other.as_str()
            ))),
        }
    }

    /// `KEEP_PAUSED` — matrix: OK from PENDING_REENTRY and PAUSED(auto).
    fn keep_paused(&mut self) -> EngineResult<Value> {
        let mut b = self.require_slot_block()?;
        match b.state {
            BlockState::PendingReentry => {
                // §4.2: freeze remaining against the idle ONSET anchor so
                // disclaimed idle does not consume the ping interval.
                b.remaining_ping_seconds = match (self.next_ping_mono, self.idle_boottime_anchor) {
                    (Some(np), Some(anchor)) => Some((np - anchor).max(0)),
                    (Some(np), None) => Some((np - self.now_boottime()).max(0)),
                    (None, _) => Some(0),
                };
                self.clear_ping_deadline(&mut b);
                b.pending_idle_span_seconds = None;
                self.clear_idle_anchors(&mut b);
                self.presence = 0;
                self.presence_anchor = None;
                b.state = BlockState::Paused;
                b.auto_paused = false;
                self.persist_block(&b)?;
                self.emit(
                    ev::RETURN_PROMPT_ANSWERED,
                    Some(&b.id),
                    json!({"action": "keep_paused", "auto": false}),
                )?;
                self.block = Some(b.clone());
                self.emit(
                    ev::BLOCK_PAUSED,
                    Some(&b.id),
                    json!({"reason": "user_choice"}),
                )?;
                Ok(json!({"kept_paused": true}))
            }
            BlockState::Paused if b.auto_paused => {
                // §4.2 PAUSED(auto) KEEP_PAUSED row: clear the flag + prompt
                // bookkeeping; stays paused as a normal manual pause.
                b.auto_paused = false;
                b.pending_idle_span_seconds = None;
                self.clear_idle_anchors(&mut b);
                self.presence = 0;
                self.presence_anchor = None;
                self.persist_block(&b)?;
                self.emit(
                    ev::RETURN_PROMPT_ANSWERED,
                    Some(&b.id),
                    json!({"action": "keep_paused", "auto": false}),
                )?;
                self.block = Some(b.clone());
                self.emit(
                    ev::BLOCK_PAUSED,
                    Some(&b.id),
                    json!({"reason": "user_choice"}),
                )?;
                Ok(json!({"kept_paused": true}))
            }
            other => Err(invalid_state(format!(
                "KEEP_PAUSED requires PENDING_REENTRY or PAUSED(auto) (got {})",
                other.as_str()
            ))),
        }
    }

    /// `COMPLETE` — matrix: OK from ACTIVE and both PAUSED columns.
    fn complete(&mut self) -> EngineResult<Value> {
        let mut b = self.require_slot_block()?;
        match b.state {
            BlockState::Active | BlockState::Paused => {}
            other => {
                return Err(invalid_state(format!(
                    "COMPLETE requires ACTIVE or PAUSED (got {})",
                    other.as_str()
                )))
            }
        }
        if b.state == BlockState::Active && b.ping_outstanding {
            self.emit(
                ev::PING_RESPONDED,
                Some(&b.id),
                json!({"disposition": "complete", "auto": false}),
            )?;
            b.ping_outstanding = false;
            self.ping_response_deadline = None;
        }
        if b.state == BlockState::Active {
            self.stamp_heartbeat(&mut b, super::HbCase::Live);
        }
        self.resolve_lineage(&b, LineageKind::Complete)?;
        self.finish_terminal(&mut b, BlockState::Completed)?;
        self.persist_block(&b)?;
        self.emit(ev::BLOCK_COMPLETED, Some(&b.id), json!({}))?;
        self.block = None;
        Ok(json!({"completed": true}))
    }

    /// `DROP` — matrix: OK from PENDING, ACTIVE and both PAUSED columns.
    fn drop_block(&mut self) -> EngineResult<Value> {
        let mut b = self.require_slot_block()?;
        match b.state {
            BlockState::Pending => {
                // §6.10 From PENDING: revert, do not supersede.
                self.resolve_lineage(&b, LineageKind::Revert)?;
                self.finish_terminal(&mut b, BlockState::Dropped)?;
                self.persist_block(&b)?;
                self.emit(ev::BLOCK_DROPPED, Some(&b.id), json!({}))?;
                self.block = None;
                Ok(json!({"dropped": true}))
            }
            BlockState::Active | BlockState::Paused => {
                if b.state == BlockState::Active && b.ping_outstanding {
                    self.emit(
                        ev::PING_RESPONDED,
                        Some(&b.id),
                        json!({"disposition": "drop", "auto": false}),
                    )?;
                    b.ping_outstanding = false;
                    self.ping_response_deadline = None;
                }
                if b.state == BlockState::Active {
                    self.stamp_heartbeat(&mut b, super::HbCase::Live);
                }
                self.resolve_lineage(&b, LineageKind::Supersede)?;
                self.finish_terminal(&mut b, BlockState::Dropped)?;
                self.persist_block(&b)?;
                self.emit(ev::BLOCK_DROPPED, Some(&b.id), json!({}))?;
                self.block = None;
                Ok(json!({"dropped": true}))
            }
            other => Err(invalid_state(format!(
                "DROP requires PENDING, ACTIVE or PAUSED (got {})",
                other.as_str()
            ))),
        }
    }

    /// `POSTPONE` — matrix: OK from ACTIVE, both PAUSED columns and
    /// PENDING_REENTRY; §6.1 min_chunk rule turns sub-chunk postpones into
    /// drops with zero debt.
    fn postpone(&mut self) -> EngineResult<Value> {
        let mut b = self.require_slot_block()?;
        match b.state {
            BlockState::Active | BlockState::Paused | BlockState::PendingReentry => {}
            other => {
                return Err(invalid_state(format!(
                    "POSTPONE requires ACTIVE, PAUSED or PENDING_REENTRY (got {})",
                    other.as_str()
                )))
            }
        }
        if b.state == BlockState::Active && b.ping_outstanding {
            self.emit(
                ev::PING_RESPONDED,
                Some(&b.id),
                json!({"disposition": "postpone", "auto": false}),
            )?;
            b.ping_outstanding = false;
            self.ping_response_deadline = None;
        }
        // Snapshot the live value BEFORE the exit stamp: stamping re-anchors
        // the shared uptime anchor while the in-memory checkpoint is still
        // stale, so a subsequent elapsed_live() read would under-count (T45).
        let elapsed_now = self.elapsed_live();
        if b.state == BlockState::Active {
            self.stamp_heartbeat(&mut b, super::HbCase::Live);
        }
        let remaining = b.remaining_seconds(elapsed_now);
        // v2 §2.3: SKIP_CLEAN postpones with ZERO debt — the honest
        // POSTPONED state, never an obligation, never triage.
        if b.on_unfinished == OnUnfinished::SkipClean {
            self.resolve_lineage(&b, LineageKind::Supersede)?;
            self.finish_terminal(&mut b, BlockState::Postponed)?;
            self.persist_block(&b)?;
            self.emit(
                ev::BLOCK_POSTPONED,
                Some(&b.id),
                json!({"reason": "skip_clean", "remaining_seconds": remaining}),
            )?;
            self.block = None;
            return Ok(
                json!({"postponed": true, "remaining_seconds": remaining, "debt": false}),
            );
        }
        match remaining {
            Some(r) if r < self.settings.min_chunk => {
                // §6.1: below min_chunk the postpone resolves to DROPPED with
                // zero debt (ADR-020 / ADR-005 addendum).
                self.resolve_lineage(&b, LineageKind::Supersede)?;
                self.finish_terminal(&mut b, BlockState::Dropped)?;
                self.persist_block(&b)?;
                self.emit(
                    ev::BLOCK_DROPPED,
                    Some(&b.id),
                    json!({"reason": "below_min_chunk", "remaining_seconds": r}),
                )?;
                self.block = None;
                return Ok(json!({"dropped": true, "remaining_seconds": r}));
            }
            // v2 §2.1: untimed (remaining = null) postpones into an untimed
            // FLOATING/PARKED obligation — min_chunk never drops it.
            _ => {}
        }
        self.create_obligation_from_block(&b, elapsed_now)?;
        self.resolve_lineage(&b, LineageKind::Supersede)?;
        self.finish_terminal(&mut b, BlockState::Postponed)?;
        self.persist_block(&b)?;
        self.emit(
            ev::BLOCK_POSTPONED,
            Some(&b.id),
            json!({"remaining_seconds": remaining}),
        )?;
        self.block = None;
        Ok(json!({"postponed": true, "remaining_seconds": remaining}))
    }

    /// `SNOOZE` — ACTIVE + outstanding ping; §4.2 SNOOZE(n) row.
    fn snooze(&mut self, p: SnoozePayload) -> EngineResult<Value> {
        let mut b = self.require_slot_block()?;
        if b.state != BlockState::Active || !b.ping_outstanding {
            return Err(invalid_state(
                "SNOOZE requires ACTIVE with an outstanding ping",
            ));
        }
        if !(60..=1800).contains(&p.seconds) {
            return Err(precondition_failed(format!(
                "snooze seconds must be 60–1800 (got {})",
                p.seconds
            )));
        }
        b.ping_outstanding = false;
        self.ping_response_deadline = None;
        self.set_ping_deadline(&mut b, p.seconds)?;
        self.persist_block(&b)?;
        self.block = Some(b.clone());
        self.emit(
            ev::PING_RESPONDED,
            Some(&b.id),
            json!({"disposition": "snooze", "auto": false, "snooze_seconds": p.seconds}),
        )?;
        Ok(json!({"snoozed": true, "seconds": p.seconds}))
    }

    /// `STILL_ON_IT` — ACTIVE + outstanding ping; reschedule at +interval.
    fn still_on_it(&mut self) -> EngineResult<Value> {
        let mut b = self.require_slot_block()?;
        if b.state != BlockState::Active || !b.ping_outstanding {
            return Err(invalid_state(
                "STILL_ON_IT requires ACTIVE with an outstanding ping",
            ));
        }
        b.ping_outstanding = false;
        self.ping_response_deadline = None;
        let interval = b.ping_interval_seconds;
        self.set_ping_deadline(&mut b, interval)?;
        self.persist_block(&b)?;
        self.block = Some(b.clone());
        self.emit(
            ev::PING_RESPONDED,
            Some(&b.id),
            json!({"disposition": "still_on_it", "auto": false}),
        )?;
        Ok(json!({"rescheduled": true}))
    }

    // =====================================================================
    // Obligations (§6)
    // =====================================================================

    /// §6.2 obligation creation: title copied, `postpone_count` = source
    /// block's + 1, FLOATING under the cap else PARKED, mid-day creation
    /// after triage completion stamps `triaged_day_id`.
    fn create_obligation_from_block(
        &mut self,
        b: &Block,
        elapsed_live: i64,
    ) -> EngineResult<Obligation> {
        let now = self.now_wall();
        let floating = self.store.count_obligations(ObligationState::Floating)?;
        let parked = floating >= self.settings.max_floating;
        let day = self.day.clone();
        let o = Obligation {
            id: uuid::Uuid::new_v4().to_string(),
            title: b.title.clone(),
            remaining_seconds: b.remaining_seconds(elapsed_live),
            preset_tag: b.preset_tag.clone(),
            postpone_count: b.postpone_count + 1,
            state: if parked {
                ObligationState::Parked
            } else {
                ObligationState::Floating
            },
            triaged_day_id: match (&day, day.as_ref().and_then(|d| d.triage_completed_at)) {
                (Some(d), Some(_)) => Some(d.id.clone()),
                _ => None,
            },
            created_at: now,
            resolved_at: None,
        };
        self.store.insert_obligation(&o)?;
        // v2 §3.3 lineage: the block's checklist travels onto the obligation,
        // preserving checked state.
        self.copy_checklist(
            ChecklistParent::Block,
            &b.id,
            ChecklistParent::Obligation,
            &o.id,
            true,
            None,
        )?;
        self.emit(
            ev::OBLIGATION_CREATED,
            Some(&o.id),
            json!({"title": o.title, "remaining_seconds": o.remaining_seconds,
                   "state": o.state.as_str(), "postpone_count": o.postpone_count,
                   "preset_tag": o.preset_tag}),
        )?;
        if parked {
            // Overflow is created PARKED, never rejected (ADR-008).
            self.emit(
                ev::OBLIGATION_PARKED,
                Some(&o.id),
                json!({"reason": "cap_overflow"}),
            )?;
        }
        self.emit_surface("OBLIGATION_UPDATED", json!({"id": o.id}));
        Ok(o)
    }

    /// §6.10 lineage resolution for a block reaching a terminal state.
    fn resolve_lineage(&mut self, b: &Block, kind: LineageKind) -> EngineResult<()> {
        let Some(src_id) = b.source_obligation_id.clone() else {
            return Ok(());
        };
        let Some(mut o) = self.store.obligation_by_id(&src_id)? else {
            return Ok(());
        };
        let now = self.now_wall();
        match kind {
            LineageKind::Complete => {
                o.state = ObligationState::Completed;
                o.resolved_at = Some(now);
                self.persist_obligation(&o)?;
                // No OBLIGATION_COMPLETED event type exists in §3.4; the
                // surface refresh carries the change.
                self.emit_surface(
                    "OBLIGATION_UPDATED",
                    json!({"id": o.id, "state": "COMPLETED"}),
                );
            }
            LineageKind::Supersede => {
                o.state = ObligationState::Superseded;
                o.resolved_at = Some(now);
                self.persist_obligation(&o)?;
                self.emit(
                    ev::OBLIGATION_SUPERSEDED,
                    Some(&o.id),
                    json!({"by_block": b.id}),
                )?;
                self.emit_surface(
                    "OBLIGATION_UPDATED",
                    json!({"id": o.id, "state": "SUPERSEDED"}),
                );
            }
            LineageKind::Revert => {
                // SCHEDULED_BLOCK → FLOATING if under cap, else PARKED;
                // resolved_at stays null (the debt is back on the queue).
                let floating = self.store.count_obligations(ObligationState::Floating)?;
                let to = if floating < self.settings.max_floating {
                    ObligationState::Floating
                } else {
                    ObligationState::Parked
                };
                o.state = to;
                o.resolved_at = None;
                self.persist_obligation(&o)?;
                self.emit(
                    ev::OBLIGATION_REVERTED,
                    Some(&o.id),
                    json!({"to": to.as_str()}),
                )?;
                if to == ObligationState::Parked {
                    self.emit(
                        ev::OBLIGATION_PARKED,
                        Some(&o.id),
                        json!({"reason": "revert_at_cap"}),
                    )?;
                }
                self.emit_surface(
                    "OBLIGATION_UPDATED",
                    json!({"id": o.id, "state": to.as_str()}),
                );
            }
        }
        Ok(())
    }

    /// `SCHEDULE_OBLIGATION` — §6.4: only via explicit user intent; the
    /// engine never auto-schedules (ADR-009).
    fn schedule_obligation(&mut self, p: ObligationIdPayload) -> EngineResult<Value> {
        self.require_open_day()?;
        // §13.9 first: slot occupancy is E_PRECONDITION_FAILED regardless of
        // whether the referenced obligation exists.
        if self.block.is_some() {
            return Err(precondition_failed(
                "a block already occupies the slot (§13.9)",
            ));
        }
        let Some(mut o) = self.store.obligation_by_id(&p.obligation_id)? else {
            return Err(not_found(format!(
                "obligation {} not found",
                p.obligation_id
            )));
        };
        if !matches!(o.state, ObligationState::Floating | ObligationState::Parked) {
            return Err(invalid_state(format!(
                "SCHEDULE_OBLIGATION requires FLOATING or PARKED (got {})",
                o.state.as_str()
            )));
        }
        if self.triage_gate_closed() {
            return Err(triage_required("day-start triage is open (§6.8)"));
        }
        let day = self.day.clone().unwrap();
        let now = self.now_wall();
        let b = Block {
            id: uuid::Uuid::new_v4().to_string(),
            day_id: day.id,
            title: o.title.clone(),
            planned_seconds: o.remaining_seconds,
            on_unfinished: OnUnfinished::QueueDebt,
            preset_tag: o.preset_tag.clone(),
            elapsed_seconds: 0,
            ping_interval_seconds: self.settings.default_ping_interval,
            prewarn_seconds: self.settings.default_prewarn,
            next_ping_at: None,
            next_ping_boottime: None,
            remaining_ping_seconds: None,
            ping_outstanding: false,
            ping_emitted_at: None,
            prewarn_emitted_for_ping_boottime: None,
            ping_attempts: 0,
            auto_paused: false,
            pending_idle_span_seconds: None,
            idle_since: None,
            idle_since_boottime: None,
            overtime_started: false,
            last_heartbeat_ts: None,
            last_heartbeat_boottime: None,
            last_heartbeat_boot_id: None,
            elapsed_at_heartbeat: None,
            state: BlockState::Pending,
            created_at: now,
            started_at: None,
            ended_at: None,
            postpone_count: o.postpone_count,
            source_obligation_id: Some(o.id.clone()),
        };
        self.store.insert_block(&b)?;
        self.block = Some(b.clone());
        // v2 §3.3 lineage: the obligation's checklist travels back onto the
        // scheduled block, preserving checked state.
        self.copy_checklist(
            ChecklistParent::Obligation,
            &o.id,
            ChecklistParent::Block,
            &b.id,
            true,
            None,
        )?;
        o.state = ObligationState::ScheduledBlock;
        self.persist_obligation(&o)?;
        self.emit(
            ev::OBLIGATION_SCHEDULED,
            Some(&o.id),
            json!({"block_id": b.id, "planned_seconds": b.planned_seconds}),
        )?;
        self.emit_surface(
            "OBLIGATION_UPDATED",
            json!({"id": o.id, "state": "SCHEDULED_BLOCK"}),
        );
        self.emit(
            ev::BLOCK_CREATED,
            Some(&b.id),
            json!({"title": b.title, "from_obligation": o.id}),
        )?;
        Ok(json!({"block_id": b.id}))
    }

    /// `SHRINK_OBLIGATION` — §6.5: bounded to `[min(min_chunk, current), current]`.
    fn shrink_obligation(&mut self, p: ShrinkPayload) -> EngineResult<Value> {
        let Some(mut o) = self.store.obligation_by_id(&p.obligation_id)? else {
            return Err(not_found(format!(
                "obligation {} not found",
                p.obligation_id
            )));
        };
        if !matches!(o.state, ObligationState::Floating | ObligationState::Parked) {
            return Err(invalid_state(format!(
                "SHRINK_OBLIGATION requires FLOATING or PARKED (got {})",
                o.state.as_str()
            )));
        }
        // v2 §2.1: untimed obligations have nothing to shrink — assigning a
        // target goes through UPDATE_OBLIGATION.
        let Some(current) = o.remaining_seconds else {
            return Err(precondition_failed(
                "cannot shrink an untimed obligation (assign a target via UPDATE_OBLIGATION)",
            ));
        };
        let floor = self.settings.min_chunk.min(current);
        let target = p.seconds.clamp(floor, current);
        let previous = o.remaining_seconds;
        o.remaining_seconds = Some(target);
        self.persist_obligation(&o)?;
        self.emit(
            ev::OBLIGATION_SHRUNK,
            Some(&o.id),
            json!({"from": previous, "to": target}),
        )?;
        self.emit_surface("OBLIGATION_UPDATED", json!({"id": o.id}));
        Ok(json!({"remaining_seconds": target}))
    }

    /// `DROP_OBLIGATION` — §6.6: no confirmation is permitted (ADR-010).
    fn drop_obligation(&mut self, p: ObligationIdPayload) -> EngineResult<Value> {
        let Some(mut o) = self.store.obligation_by_id(&p.obligation_id)? else {
            return Err(not_found(format!(
                "obligation {} not found",
                p.obligation_id
            )));
        };
        if !matches!(o.state, ObligationState::Floating | ObligationState::Parked) {
            return Err(invalid_state(format!(
                "DROP_OBLIGATION requires FLOATING or PARKED (got {})",
                o.state.as_str()
            )));
        }
        o.state = ObligationState::Dropped;
        o.resolved_at = Some(self.now_wall());
        self.persist_obligation(&o)?;
        // v2 §3.3: cascade-delete the obligation's checklist rows.
        self.store
            .delete_checklist_for_parent(ChecklistParent::Obligation, &o.id)?;
        self.emit(ev::OBLIGATION_DROPPED, Some(&o.id), json!({}))?;
        self.emit_surface(
            "OBLIGATION_UPDATED",
            json!({"id": o.id, "state": "DROPPED"}),
        );
        Ok(json!({"dropped": true}))
    }

    /// `PROMOTE_OBLIGATION` — §6.3: the only PARKED → FLOATING path
    /// (ADR-022: no auto-promotion).
    fn promote_obligation(&mut self, p: ObligationIdPayload) -> EngineResult<Value> {
        let Some(mut o) = self.store.obligation_by_id(&p.obligation_id)? else {
            return Err(not_found(format!(
                "obligation {} not found",
                p.obligation_id
            )));
        };
        if o.state != ObligationState::Parked {
            return Err(invalid_state(format!(
                "PROMOTE_OBLIGATION requires PARKED (got {})",
                o.state.as_str()
            )));
        }
        let floating = self.store.count_obligations(ObligationState::Floating)?;
        if floating >= self.settings.max_floating {
            return Err(cap_reached(format!(
                "floating queue at max_floating ({})",
                self.settings.max_floating
            )));
        }
        o.state = ObligationState::Floating;
        self.persist_obligation(&o)?;
        self.emit(ev::OBLIGATION_PROMOTED, Some(&o.id), json!({}))?;
        self.emit_surface(
            "OBLIGATION_UPDATED",
            json!({"id": o.id, "state": "FLOATING"}),
        );
        Ok(json!({"promoted": true}))
    }

    // =====================================================================
    // Triage (§6.8)
    // =====================================================================

    /// `TRIAGE_DISPOSE` — one disposition per obligation per day (T39).
    fn triage_dispose(&mut self, p: TriageDisposePayload) -> EngineResult<Value> {
        let day = self.require_open_day()?;
        if !self.triage_required() {
            return Err(precondition_failed("triage is not open for this day"));
        }
        let Some(mut o) = self.store.obligation_by_id(&p.obligation_id)? else {
            return Err(not_found(format!(
                "obligation {} not found",
                p.obligation_id
            )));
        };
        if o.triaged_day_id.as_deref() == Some(day.id.as_str()) {
            return Err(precondition_failed(
                "obligation was already dispositioned this day",
            ));
        }
        match p.action.as_str() {
            "keep" => { /* §6.8: keep leaves state unchanged */ }
            "shrink" => {
                // v2 §2.1: untimed obligations are not shrinkable here.
                let Some(current) = o.remaining_seconds else {
                    return Err(precondition_failed(
                        "cannot shrink an untimed obligation in triage",
                    ));
                };
                let floor = self.settings.min_chunk.min(current);
                let target = match p.seconds {
                    None => self
                        .settings
                        .shrink_target
                        .clamp(floor, current),
                    Some(explicit) => {
                        if !(floor..=current).contains(&explicit) {
                            return Err(precondition_failed(format!(
                                "shrink seconds must be within [{floor}, {current}] (got {explicit})"
                            )));
                        }
                        explicit
                    }
                };
                let previous = o.remaining_seconds;
                o.remaining_seconds = Some(target);
                self.emit(
                    ev::OBLIGATION_SHRUNK,
                    Some(&o.id),
                    json!({"from": previous, "to": target, "via": "triage"}),
                )?;
            }
            "drop" => {
                o.state = ObligationState::Dropped;
                o.resolved_at = Some(self.now_wall());
                self.emit(
                    ev::OBLIGATION_DROPPED,
                    Some(&o.id),
                    json!({"via": "triage"}),
                )?;
            }
            "promote" => {
                if o.state != ObligationState::Parked {
                    return Err(precondition_failed(format!(
                        "promote requires PARKED (got {})",
                        o.state.as_str()
                    )));
                }
                let floating = self.store.count_obligations(ObligationState::Floating)?;
                if floating >= self.settings.max_floating {
                    return Err(cap_reached("floating queue is full"));
                }
                o.state = ObligationState::Floating;
                self.emit(
                    ev::OBLIGATION_PROMOTED,
                    Some(&o.id),
                    json!({"via": "triage"}),
                )?;
            }
            other => {
                return Err(precondition_failed(format!(
                    "unknown triage action: {other} (keep|shrink|drop|promote)"
                )))
            }
        }
        o.triaged_day_id = Some(day.id.clone());
        self.persist_obligation(&o)?;
        self.emit(
            ev::TRIAGE_DISPOSED,
            Some(&o.id),
            json!({"action": p.action, "day_id": day.id}),
        )?;
        self.emit_surface("OBLIGATION_UPDATED", json!({"id": o.id}));

        // §6.8: triage completes when zero open obligations remain
        // undispositioned for this day.
        if !self.triage_required() {
            let mut d = day;
            d.triage_completed_at = Some(self.now_wall());
            d.triage_deferred_at = None;
            self.persist_day(&d)?;
            self.day = Some(d.clone());
            self.emit(
                ev::TRIAGE_COMPLETED,
                Some(&d.id),
                json!({"reason": "complete"}),
            )?;
        }
        Ok(json!({"disposed": p.action}))
    }

    /// `DEFER_TRIAGE` — one per day (§6.8, T18/T26).
    fn defer_triage(&mut self) -> EngineResult<Value> {
        let mut day = self.require_open_day()?;
        if !self.triage_required() {
            return Err(precondition_failed("triage is not open for this day"));
        }
        if day.triage_deferred {
            return Err(EngineError::TriageDeferredLimit);
        }
        day.triage_deferred = true;
        day.triage_deferred_at = Some(self.now_wall());
        self.persist_day(&day)?;
        self.day = Some(day.clone());
        self.emit(
            ev::TRIAGE_DEFERRED,
            Some(&day.id),
            json!({"reminder_seconds": self.settings.triage_defer_reminder_seconds}),
        )?;
        Ok(json!({"deferred": true}))
    }

    // =====================================================================
    // Quiet mode / recurring check / settings (§5.5, §3.6, §3.5)
    // =====================================================================

    /// `SET_QUIET_MODE` — §5.5 semantics including the ping cleanup on
    /// enable and the grace re-anchor on disable (T33).
    fn set_quiet_mode(&mut self, p: QuietModePayload) -> EngineResult<Value> {
        let was_quiet = self.settings.quiet_mode;
        self.apply_quiet_mode(p.enabled, was_quiet)?;
        self.emit(ev::QUIET_MODE_CHANGED, None, json!({"enabled": p.enabled}))?;
        Ok(json!({"quiet_mode": p.enabled}))
    }

    /// §5.5 quiet-mode side effects. `was_quiet` is the PRE-mutation state —
    /// callers must capture it before assigning into `self.settings`
    /// (R5's re-anchor fires exactly on the `true → false` transition).
    pub(crate) fn apply_quiet_mode(&mut self, enabled: bool, was_quiet: bool) -> EngineResult<()> {
        self.settings.quiet_mode = enabled;
        self.store
            .save_setting("quiet_mode", &serde_json::json!(enabled))?;
        if enabled {
            if let Some(b) = self.block.clone() {
                if b.state == BlockState::Active && b.ping_outstanding {
                    let mut b = b;
                    b.ping_outstanding = false;
                    self.ping_response_deadline = None;
                    self.persist_block(&b)?;
                    self.block = Some(b.clone());
                    self.emit(
                        ev::PING_RESPONDED,
                        Some(&b.id),
                        json!({"disposition": "quiet_mode", "auto": true}),
                    )?;
                }
            }
        } else {
            // v2 R5: quiet-mode `true → false` re-anchors enabled alerts so
            // due times that passed while quiet never emit a simultaneous
            // flood (mirrors the WAKE rule).
            if was_quiet {
                self.reanchor_alerts_on_unquiet()?;
            }
            if let Some(b) = self.block.clone() {
                // §5.5: an overdue deadline re-anchors to +reentry_grace_seconds
                // instead of firing immediately.
                if b.state == BlockState::Active {
                    if let Some(np) = self.next_ping_mono {
                        if np <= self.now_boottime() {
                            let mut b = b;
                            let grace = self.settings.reentry_grace_seconds;
                            self.set_ping_deadline(&mut b, grace)?;
                            self.persist_block(&b)?;
                            self.block = Some(b);
                        }
                    }
                }
            }
        }
        Ok(())
    }

    /// `SET_RECURRING_CHECK` — **deprecated v1 shim** (R1). The v1 single
    /// recurring-check row now lives in `periodic_alert` (id in
    /// `meta.legacy_alert_id`); this shim preserves the entire v1 §3.6
    /// contract exactly — the 900–43200 bounds with
    /// `E_PRECONDITION_FAILED`, the `singleton` id for fresh rows, and the
    /// `SETTINGS_CHANGED` log entry. New surfaces MUST use
    /// `CREATE_ALERT` / `UPDATE_ALERT` (§2.2).
    fn set_recurring_check(&mut self, p: RecurringCheckPayload) -> EngineResult<Value> {
        // Find the legacy row, or create the v1-style "singleton" row.
        let mut alert = match self
            .alerts
            .iter()
            .position(|a| Some(&a.id) == self.legacy_alert_id.as_ref())
        {
            Some(pos) => self.alerts[pos].clone(),
            None => {
                let id = "singleton".to_string();
                let a = PeriodicAlert {
                    id: id.clone(),
                    label: "Check in".to_string(),
                    interval_seconds: 3_600,
                    active_start_local: None,
                    active_end_local: None,
                    next_due_at: None,
                    pending_since: None,
                    enabled: false,
                    last_ack_at: None,
                    created_at: self.now_wall(),
                };
                self.store.insert_periodic_alert(&a)?;
                self.store.meta_set("legacy_alert_id", &id)?;
                self.legacy_alert_id = Some(id);
                a
            }
        };
        let interval = match p.interval_seconds {
            Some(v) => {
                if !(900..=43_200).contains(&v) {
                    return Err(precondition_failed(format!(
                        "interval_seconds must be 900–43200 (got {v})"
                    )));
                }
                v
            }
            None => alert.interval_seconds,
        };
        if let Some(label) = p.label.clone() {
            alert.label = label;
        }
        alert.interval_seconds = interval;
        alert.enabled = p.enabled;
        if p.enabled {
            // §3.6: enabling during an OPEN day initializes next_due_at.
            if self.day.is_some() {
                alert.next_due_at =
                    Some(self.now_wall() + chrono::Duration::seconds(interval));
            }
            alert.pending_since = None;
        } else {
            alert.pending_since = None;
        }
        self.store.update_periodic_alert(&alert)?;
        let enabled = alert.enabled;
        let interval = alert.interval_seconds;
        self.upsert_alert_cache(alert);
        // No dedicated §3.4 event type exists for this intent; settings-style
        // change is logged (documented extension, kept from v1 verbatim).
        self.emit(
            ev::SETTINGS_CHANGED,
            None,
            json!({"recurring_check": {"enabled": enabled, "interval_seconds": interval}}),
        )?;
        Ok(json!({"enabled": enabled, "interval_seconds": interval}))
    }

    /// `ACK_RECURRING_CHECK` — **deprecated v1 shim** (R1): same contract as
    /// v1 (`RECURRING_CHECK_ACKED` token, advances the deadline, clears the
    /// pending notice) over the migrated legacy alert row.
    fn ack_recurring_check(&mut self) -> EngineResult<Value> {
        let pos = self
            .alerts
            .iter()
            .position(|a| Some(&a.id) == self.legacy_alert_id.as_ref())
            .ok_or_else(|| precondition_failed("no recurring check configured"))?;
        let mut alert = self.alerts[pos].clone();
        if !alert.enabled {
            return Err(precondition_failed("recurring check is disabled"));
        }
        let now = self.now_wall();
        alert.next_due_at = Some(now + chrono::Duration::seconds(alert.interval_seconds));
        alert.last_ack_at = Some(now);
        alert.pending_since = None;
        self.store.update_periodic_alert(&alert)?;
        let next_due = alert.next_due_at;
        self.alerts[pos] = alert;
        self.emit(
            ev::RECURRING_CHECK_ACKED,
            None,
            json!({"next_due_at": next_due}),
        )?;
        Ok(json!({"acked": true}))
    }

    /// Keep the in-memory alert cache in sync after a store write.
    fn upsert_alert_cache(&mut self, alert: PeriodicAlert) {
        match self.alerts.iter().position(|a| a.id == alert.id) {
            Some(pos) => self.alerts[pos] = alert,
            None => self.alerts.push(alert),
        }
    }

    /// v2 §2.2 / R5: clear `pending_since` and re-anchor enabled alerts to
    /// `now + interval` (WAKE and quiet-mode-off both use this). Must be
    /// called inside an open transaction (caller-managed).
    fn reanchor_alerts_internal(&mut self) -> EngineResult<()> {
        let now = self.now_wall();
        for a in self.alerts.iter_mut() {
            if a.enabled {
                a.next_due_at = Some(now + chrono::Duration::seconds(a.interval_seconds));
                a.pending_since = None;
            }
        }
        self.persist_all_alerts()
    }

    /// v2 §2.2: WAKE re-anchor — overnight time never triggers a flood of
    /// stale alerts (T65).
    fn reanchor_alerts_on_wake(&mut self) {
        if let Err(e) = self.reanchor_alerts_internal() {
            self.report_error("reanchor_alerts_wake", &e);
        }
    }

    /// v2 §2.2: SLEEP clears every pending alert notice. Runs inside the
    /// caller's (SLEEP) transaction — no nested `run_tx` here.
    fn clear_alert_pending(&mut self) {
        let any = self.alerts.iter_mut().any(|a| a.pending_since.take().is_some());
        if any {
            let res = self.persist_all_alerts();
            if let Err(e) = res {
                self.report_error("clear_alert_pending", &e);
            }
        }
    }

    /// Persist every cached alert (callers already inside a transaction).
    fn persist_all_alerts(&mut self) -> EngineResult<()> {
        for a in &self.alerts {
            self.store.update_periodic_alert(a)?;
        }
        Ok(())
    }

    /// v2 R5: quiet-mode `true → false` re-anchors enabled alerts (mirrors
    /// WAKE) so alerts whose due times passed while quiet never flood.
    /// Must run inside an open transaction.
    fn reanchor_alerts_on_unquiet(&mut self) -> EngineResult<()> {
        self.reanchor_alerts_internal()
    }

    /// `SET_SETTING` — §3.5 range + cross-validation. `quiet_mode` routes
    /// through the full §5.5 side effects and also emits
    /// `QUIET_MODE_CHANGED` (a settings-key write and the dedicated intent
    /// must be indistinguishable to surfaces).
    fn set_setting(&mut self, p: SettingPayload) -> EngineResult<Value> {
        let is_quiet = p.key == "quiet_mode";
        // Capture BEFORE `set_key` assigns into `self.settings` — the R5
        // re-anchor is a transition detector.
        let was_quiet = is_quiet && self.settings.quiet_mode;
        let updated = self.settings.set_key(&p.key, p.value.clone())?;
        self.settings = updated;
        self.store.save_setting(&p.key, &p.value)?;
        if is_quiet {
            let enabled = serde_json::from_value::<bool>(p.value.clone())
                .map_err(|e| invalid_payload(format!("quiet_mode: {e}")))?;
            self.apply_quiet_mode(enabled, was_quiet)?;
            self.emit(
                ev::QUIET_MODE_CHANGED,
                None,
                json!({"enabled": enabled, "via": "set_setting"}),
            )?;
        }
        self.emit(ev::SETTINGS_CHANGED, None, json!({"key": p.key}))?;
        Ok(json!({"key": p.key, "value": p.value}))
    }

    /// `QUIT` — §11: stamp a final case-2 heartbeat so a clean restart loses
    /// 0 s of elapsed (T51). The shell exits after this ack.
    fn quit_stamp(&mut self) -> EngineResult<Value> {
        if let Some(mut b) = self.block.clone() {
            if b.state == BlockState::Active {
                self.stamp_heartbeat(&mut b, super::HbCase::Live);
                self.persist_block(&b)?;
                self.block = Some(b);
            }
        }
        Ok(json!({"quit": true}))
    }
    // =====================================================================
    // v2 §4.1 — queue capture, one-click start / switch, quick-extend
    // =====================================================================
}

/// Validated fields for a new block, shared by `CREATE_BLOCK`,
/// `CREATE_AND_START_BLOCK` and `SWITCH_TO_BLOCK` (§2.1/§5.2).
struct NewBlockSpec {
    title: String,
    planned_seconds: Option<i64>,
    on_unfinished: OnUnfinished,
    preset_tag: Option<String>,
    interval: i64,
    prewarn: i64,
}

impl Engine {

    fn new_block_spec(&self, p: &CreateBlockPayload) -> EngineResult<NewBlockSpec> {
        let title = p.title.trim().to_string();
        if title.is_empty() || title.chars().count() > 120 {
            return Err(precondition_failed("title must be 1–120 characters"));
        }
        if let Some(planned) = p.planned_seconds {
            if planned < 60 {
                return Err(precondition_failed(format!(
                    "planned_seconds must be >= 60 when provided (got {planned})"
                )));
            }
        }
        let (lo, hi) = ping_interval_bounds();
        let interval = p
            .ping_interval_seconds
            .unwrap_or(self.settings.default_ping_interval);
        if !(lo..=hi).contains(&interval) {
            return Err(precondition_failed(format!(
                "ping_interval_seconds must be {lo}–{hi} (got {interval})"
            )));
        }
        let prewarn = p.prewarn_seconds.unwrap_or(self.settings.default_prewarn);
        if !(crate::settings::PREWARN_BOUNDS.0..=crate::settings::PREWARN_BOUNDS.1)
            .contains(&prewarn)
        {
            return Err(precondition_failed(format!(
                "prewarn_seconds must be 0–600 (got {prewarn})"
            )));
        }
        if prewarn >= interval {
            return Err(precondition_failed(format!(
                "resolved prewarn_seconds ({prewarn}) must be < resolved ping_interval_seconds ({interval})"
            )));
        }
        Ok(NewBlockSpec {
            title,
            planned_seconds: p.planned_seconds,
            on_unfinished: p.on_unfinished.unwrap_or(OnUnfinished::QueueDebt),
            preset_tag: p.preset_tag.clone(),
            interval,
            prewarn,
        })
    }

    /// Build a PENDING block from a spec (caller activates/persists).
    fn build_block(
        &self,
        day_id: &str,
        spec: &NewBlockSpec,
        postpone_count: i64,
        source_obligation_id: Option<String>,
    ) -> Block {
        let now = self.now_wall();
        Block {
            id: uuid::Uuid::new_v4().to_string(),
            day_id: day_id.to_string(),
            title: spec.title.clone(),
            planned_seconds: spec.planned_seconds,
            on_unfinished: spec.on_unfinished,
            preset_tag: spec.preset_tag.clone(),
            elapsed_seconds: 0,
            ping_interval_seconds: spec.interval,
            prewarn_seconds: spec.prewarn,
            next_ping_at: None,
            next_ping_boottime: None,
            remaining_ping_seconds: None,
            ping_outstanding: false,
            ping_emitted_at: None,
            prewarn_emitted_for_ping_boottime: None,
            ping_attempts: 0,
            auto_paused: false,
            pending_idle_span_seconds: None,
            idle_since: None,
            idle_since_boottime: None,
            overtime_started: false,
            last_heartbeat_ts: None,
            last_heartbeat_boottime: None,
            last_heartbeat_boot_id: None,
            elapsed_at_heartbeat: None,
            state: BlockState::Pending,
            created_at: now,
            started_at: None,
            ended_at: None,
            postpone_count,
            source_obligation_id,
        }
    }

    /// §4.2 `START` transition on a fresh PENDING block: ACTIVE + ping
    /// deadline + entry heartbeat. Caller persists after.
    fn activate_fresh_block(&mut self, b: &mut Block) -> EngineResult<()> {
        b.started_at = Some(self.now_wall());
        b.overtime_started = false;
        b.state = BlockState::Active;
        let interval = b.ping_interval_seconds;
        self.set_ping_deadline(b, interval)?;
        self.stamp_heartbeat(b, super::HbCase::Entry);
        Ok(())
    }

    /// `CREATE_OBLIGATION` — §4.1 anytime queue capture. Never blocked by a
    /// busy slot or the triage gate; untimed allowed (§2.1).
    fn create_obligation(&mut self, p: CreateObligationPayload) -> EngineResult<Value> {
        let day = self.require_open_day()?;
        let title = p.title.trim().to_string();
        if title.is_empty() || title.chars().count() > 120 {
            return Err(precondition_failed("title must be 1–120 characters"));
        }
        if let Some(planned) = p.planned_seconds {
            if planned < 60 {
                return Err(precondition_failed(format!(
                    "planned_seconds must be >= 60 when provided (got {planned})"
                )));
            }
        }
        let floating = self.store.count_obligations(ObligationState::Floating)?;
        let parked = floating >= self.settings.max_floating;
        let o = Obligation {
            id: uuid::Uuid::new_v4().to_string(),
            title,
            remaining_seconds: p.planned_seconds,
            preset_tag: p.preset_tag,
            postpone_count: 0,
            state: if parked {
                ObligationState::Parked
            } else {
                ObligationState::Floating
            },
            // §4.1: never re-closes the triage gate.
            triaged_day_id: day.triage_completed_at.map(|_| day.id.clone()),
            created_at: self.now_wall(),
            resolved_at: None,
        };
        self.store.insert_obligation(&o)?;
        self.emit(
            ev::OBLIGATION_CREATED,
            Some(&o.id),
            json!({"title": o.title, "remaining_seconds": o.remaining_seconds,
                   "state": o.state.as_str(), "postpone_count": o.postpone_count,
                   "via": "create_obligation"}),
        )?;
        if parked {
            self.emit(
                ev::OBLIGATION_PARKED,
                Some(&o.id),
                json!({"reason": "cap_overflow"}),
            )?;
        }
        self.emit_surface("OBLIGATION_UPDATED", json!({"id": o.id}));
        Ok(json!({"obligation_id": o.id, "state": o.state.as_str()}))
    }

    /// `UPDATE_OBLIGATION` — §5.2: title and/or target edit on a queued item.
    /// Timed↔untimed both allowed (R9 note 9): absent = unchanged, null =
    /// untimed, value = new target (≥ 60).
    fn update_obligation(&mut self, p: UpdateObligationPayload) -> EngineResult<Value> {
        let Some(mut o) = self.store.obligation_by_id(&p.obligation_id)? else {
            return Err(not_found(format!(
                "obligation {} not found",
                p.obligation_id
            )));
        };
        if !matches!(o.state, ObligationState::Floating | ObligationState::Parked) {
            return Err(invalid_state(format!(
                "UPDATE_OBLIGATION requires FLOATING or PARKED (got {})",
                o.state.as_str()
            )));
        }
        if let Some(title) = p.title {
            let t = title.trim().to_string();
            if t.is_empty() || t.chars().count() > 120 {
                return Err(precondition_failed("title must be 1–120 characters"));
            }
            o.title = t;
        }
        match p.remaining_seconds {
            Some(target) => match target {
                None => o.remaining_seconds = None,
                Some(v) => {
                    if v < 60 {
                        return Err(precondition_failed(format!(
                            "remaining_seconds must be >= 60 when timed (got {v})"
                        )));
                    }
                    o.remaining_seconds = Some(v);
                }
            },
            None => {}
        }
        self.persist_obligation(&o)?;
        self.emit_surface("OBLIGATION_UPDATED", json!({"id": o.id}));
        Ok(json!({"obligation_id": o.id, "remaining_seconds": o.remaining_seconds}))
    }

    /// `CREATE_AND_START_BLOCK` — §4.1: atomic create + start when the slot
    /// is free (eliminates the two-step click).
    fn create_and_start_block(&mut self, p: CreateBlockPayload) -> EngineResult<Value> {
        let day = self.require_open_day()?;
        if self.block.is_some() {
            return Err(precondition_failed(
                "a block already occupies the slot (use SWITCH_TO_BLOCK)",
            ));
        }
        if self.triage_gate_closed() {
            return Err(triage_required("day-start triage is open (§6.8)"));
        }
        let spec = self.new_block_spec(&p)?;
        let mut b = self.build_block(&day.id, &spec, 0, None);
        self.store.insert_block(&b)?;
        self.activate_fresh_block(&mut b)?;
        self.persist_block(&b)?;
        self.block = Some(b.clone());
        self.emit(
            ev::BLOCK_CREATED,
            Some(&b.id),
            json!({"title": b.title, "planned_seconds": b.planned_seconds,
                   "on_unfinished": b.on_unfinished.as_str(), "preset_tag": b.preset_tag}),
        )?;
        self.emit(
            ev::BLOCK_STARTED,
            Some(&b.id),
            json!({"started_at": b.started_at, "via": "create_and_start"}),
        )?;
        Ok(json!({"block_id": b.id, "started": true}))
    }

    /// §4.1 shared switch resolution — cleanly resolves whatever occupies
    /// the slot so a new block can start. PENDING reverts per §6.10;
    /// ACTIVE/PAUSED/PENDING_REENTRY postpone, queueing debt only when
    /// `on_unfinished = QUEUE_DEBT` (undecided PENDING_REENTRY absence is
    /// disclaimed per §4.2 — the outstanding ping, if any, is auto-answered
    /// `postpone`). Runs inside the caller's transaction.
    fn resolve_slot_for_switch(&mut self) -> EngineResult<()> {
        let mut b = self.require_slot_block()?;
        match b.state {
            BlockState::Pending => {
                self.resolve_lineage(&b, LineageKind::Revert)?;
                self.finish_terminal(&mut b, BlockState::Dropped)?;
                self.persist_block(&b)?;
                self.emit(
                    ev::BLOCK_DROPPED,
                    Some(&b.id),
                    json!({"reason": "switch_reverted_pending"}),
                )?;
                self.block = None;
            }
            BlockState::Active | BlockState::Paused | BlockState::PendingReentry => {
                if b.state == BlockState::Active && b.ping_outstanding {
                    self.emit(
                        ev::PING_RESPONDED,
                        Some(&b.id),
                        json!({"disposition": "postpone", "auto": true, "reason": "switch"}),
                    )?;
                    b.ping_outstanding = false;
                    self.ping_response_deadline = None;
                }
                let elapsed_now = self.elapsed_live();
                if b.state == BlockState::Active {
                    self.stamp_heartbeat(&mut b, super::HbCase::Live);
                }
                let remaining = b.remaining_seconds(elapsed_now);
                let skip_clean = b.on_unfinished == OnUnfinished::SkipClean;
                let queue = !skip_clean
                    && match remaining {
                        None => true,
                        Some(r) => r >= self.settings.min_chunk,
                    };
                if queue {
                    self.create_obligation_from_block(&b, elapsed_now)?;
                }
                self.resolve_lineage(&b, LineageKind::Supersede)?;
                let terminal = if queue || skip_clean {
                    BlockState::Postponed
                } else {
                    BlockState::Dropped
                };
                self.finish_terminal(&mut b, terminal)?;
                self.persist_block(&b)?;
                if terminal == BlockState::Postponed {
                    self.emit(
                        ev::BLOCK_POSTPONED,
                        Some(&b.id),
                        json!({"reason": "switch", "remaining_seconds": remaining,
                               "debt": queue}),
                    )?;
                } else {
                    self.emit(
                        ev::BLOCK_DROPPED,
                        Some(&b.id),
                        json!({"reason": "switch_below_min_chunk"}),
                    )?;
                }
                self.block = None;
            }
            other => {
                return Err(invalid_state(format!(
                    "SWITCH requires a non-terminal slot block (got {})",
                    other.as_str()
                )))
            }
        }
        Ok(())
    }

    /// `SWITCH_TO_BLOCK` — §4.1: resolve current + create/start the new one.
    fn switch_to_block(&mut self, p: CreateBlockPayload) -> EngineResult<Value> {
        let day = self.require_open_day()?;
        // Slot MUST be occupied for a switch (§5.2 preconditions).
        if self.block.is_none() {
            return Err(precondition_failed(
                "no block occupies the slot (use CREATE_AND_START_BLOCK)",
            ));
        }
        if self.triage_gate_closed() {
            return Err(triage_required("day-start triage is open (§6.8)"));
        }
        let spec = self.new_block_spec(&p)?;
        self.resolve_slot_for_switch()?;
        let mut b = self.build_block(&day.id, &spec, 0, None);
        self.store.insert_block(&b)?;
        self.activate_fresh_block(&mut b)?;
        self.persist_block(&b)?;
        self.block = Some(b.clone());
        self.emit(
            ev::BLOCK_CREATED,
            Some(&b.id),
            json!({"title": b.title, "planned_seconds": b.planned_seconds,
                   "on_unfinished": b.on_unfinished.as_str(), "preset_tag": b.preset_tag,
                   "via": "switch"}),
        )?;
        self.emit(
            ev::BLOCK_STARTED,
            Some(&b.id),
            json!({"started_at": b.started_at, "via": "switch"}),
        )?;
        Ok(json!({"block_id": b.id, "started": true, "switched": true}))
    }

    /// `SWITCH_TO_OBLIGATION` — §4.1: resolve current (if any) + schedule &
    /// start the chosen obligation atomically.
    fn switch_to_obligation(&mut self, p: ObligationIdPayload) -> EngineResult<Value> {
        let day = self.require_open_day()?;
        let Some(mut o) = self.store.obligation_by_id(&p.obligation_id)? else {
            return Err(not_found(format!(
                "obligation {} not found",
                p.obligation_id
            )));
        };
        if !matches!(o.state, ObligationState::Floating | ObligationState::Parked) {
            return Err(invalid_state(format!(
                "SWITCH_TO_OBLIGATION requires FLOATING or PARKED (got {})",
                o.state.as_str()
            )));
        }
        if self.triage_gate_closed() {
            return Err(triage_required("day-start triage is open (§6.8)"));
        }
        if self.block.is_some() {
            self.resolve_slot_for_switch()?;
        }
        let spec = NewBlockSpec {
            title: o.title.clone(),
            planned_seconds: o.remaining_seconds,
            on_unfinished: OnUnfinished::QueueDebt,
            preset_tag: o.preset_tag.clone(),
            interval: self.settings.default_ping_interval,
            prewarn: self.settings.default_prewarn,
        };
        let mut b = self.build_block(&day.id, &spec, o.postpone_count, Some(o.id.clone()));
        self.store.insert_block(&b)?;
        self.activate_fresh_block(&mut b)?;
        self.persist_block(&b)?;
        self.block = Some(b.clone());
        // v2 §3.3 lineage: checklist travels back onto the block.
        self.copy_checklist(
            ChecklistParent::Obligation,
            &o.id,
            ChecklistParent::Block,
            &b.id,
            true,
            None,
        )?;
        o.state = ObligationState::ScheduledBlock;
        self.persist_obligation(&o)?;
        self.emit(
            ev::OBLIGATION_SCHEDULED,
            Some(&o.id),
            json!({"block_id": b.id, "via": "switch"}),
        )?;
        self.emit_surface(
            "OBLIGATION_UPDATED",
            json!({"id": o.id, "state": "SCHEDULED_BLOCK"}),
        );
        self.emit(
            ev::BLOCK_CREATED,
            Some(&b.id),
            json!({"title": b.title, "from_obligation": o.id, "via": "switch"}),
        )?;
        self.emit(
            ev::BLOCK_STARTED,
            Some(&b.id),
            json!({"started_at": b.started_at, "via": "switch"}),
        )?;
        Ok(json!({"block_id": b.id, "started": true, "switched": true}))
    }

    /// `EXTEND_BLOCK` — §4.1 quick-extend: `+delta` (60..=14400) onto a
    /// timed, non-terminal block; resets `overtime_started` when the new
    /// plan is back above elapsed.
    fn extend_block(&mut self, p: ExtendBlockPayload) -> EngineResult<Value> {
        if !(60..=14_400).contains(&p.delta_seconds) {
            return Err(precondition_failed(format!(
                "delta_seconds must be 60–14400 (got {})",
                p.delta_seconds
            )));
        }
        let Some(mut b) = self.store.block_by_id(&p.block_id)? else {
            return Err(not_found(format!("block {} not found", p.block_id)));
        };
        if b.state.is_terminal() {
            return Err(invalid_state(format!(
                "EXTEND_BLOCK requires a non-terminal block (got {})",
                b.state.as_str()
            )));
        }
        let Some(planned) = b.planned_seconds else {
            return Err(precondition_failed(
                "EXTEND_BLOCK requires a timed block (planned_seconds is null)",
            ));
        };
        b.planned_seconds = Some(planned + p.delta_seconds);
        if self.elapsed_live() < planned + p.delta_seconds {
            b.overtime_started = false;
        }
        self.persist_block(&b)?;
        if let Some(slot) = self.block.clone() {
            if slot.id == b.id {
                self.block = Some(b.clone());
            }
        }
        self.emit(
            ev::BLOCK_UPDATED,
            Some(&b.id),
            json!({"delta_seconds": p.delta_seconds,
                   "planned_seconds": b.planned_seconds,
                   "overtime_reset": b.overtime_started}),
        )?;
        Ok(json!({"block_id": b.id, "planned_seconds": b.planned_seconds}))
    }

    // =====================================================================
    // v2 §1 — routines (templates, materialization, instances)
    // =====================================================================

    /// §1.2 validation + default resolution. Returns the fully-resolved
    /// template (span-derived `planned_seconds` for CLOCK windows, default
    /// `window_remind_minutes` = 10 for anchored templates).
    fn resolve_template(
        &self,
        title: &str,
        kind: RoutineKind,
        days_mask: Option<i64>,
        interval_days: Option<i64>,
        cadence_mode: CadenceMode,
        next_due_date: Option<String>,
        anchor_basis: AnchorBasis,
        start_time_local: Option<String>,
        end_time_local: Option<String>,
        wake_offset_seconds: Option<i64>,
        duration_mode: Option<DurationMode>,
        planned_seconds: Option<i64>,
        ping_interval_seconds: Option<i64>,
        prewarn_seconds: Option<i64>,
        window_remind_minutes: Option<i64>,
        on_unfinished: OnUnfinished,
        preset_tag: Option<String>,
        enabled: bool,
    ) -> EngineResult<RoutineTemplate> {
        let title = title.trim().to_string();
        if title.is_empty() || title.chars().count() > 120 {
            return Err(precondition_failed("title must be 1–120 characters"));
        }
        let mut days_mask = days_mask;
        let mut interval_days = interval_days;
        let mut next_due_date = next_due_date;
        match kind {
            RoutineKind::Weekly => {
                let Some(mask) = days_mask else {
                return Err(precondition_failed(
                    "WEEKLY routines require days_mask (Mon=1..Sun=64)",
                ));
            };
                if !(1..=127).contains(&mask) {
                    return Err(precondition_failed(format!(
                        "days_mask must be 1–127 (got {mask})"
                    )));
                }
                interval_days = None;
            }
            RoutineKind::EveryNDays => {
                let Some(interval) = interval_days else {
                return Err(precondition_failed(
                    "EVERY_N_DAYS routines require interval_days (1–365)",
                ));
            };
                if !(1..=365).contains(&interval) {
                    return Err(precondition_failed(format!(
                        "interval_days must be 1–365 (got {interval})"
                    )));
                }
                if next_due_date.is_none() {
                    // §1.2: defaults to local_today on create.
                    next_due_date = Some(self.local_date_string(self.now_wall()));
                }
                days_mask = None;
            }
        }
        let mut start_minutes: Option<i64> = None;
        let mut end_minutes: Option<i64> = None;
        match anchor_basis {
            AnchorBasis::Unanchored => {}
            AnchorBasis::Clock => {
                let Some(start) = start_time_local.as_deref() else {
                return Err(precondition_failed(
                    "CLOCK routines require start_time_local (HH:MM)",
                ));
            };
                start_minutes = Some(
                    Self::parse_hhmm(start)
                        .ok_or_else(|| precondition_failed("start_time_local must be HH:MM (00:00–23:59)"))?,
                );
                if let Some(end) = end_time_local.as_deref() {
                    end_minutes = Some(
                        Self::parse_hhmm(end)
                            .ok_or_else(|| precondition_failed("end_time_local must be HH:MM (00:00–23:59)"))?,
                    );
                }
            }
            AnchorBasis::AfterWake => {
                let Some(off) = wake_offset_seconds else {
                return Err(precondition_failed(
                    "AFTER_WAKE routines require wake_offset_seconds (>= 0)",
                ));
            };
                if off < 0 {
                    return Err(precondition_failed(format!(
                        "wake_offset_seconds must be >= 0 (got {off})"
                    )));
                }
            }
            AnchorBasis::WindDown => {
                if let Some(off) = wake_offset_seconds {
                    if off < 0 {
                        return Err(precondition_failed(format!(
                            "wake_offset_seconds must be >= 0 or null (got {off})"
                        )));
                    }
                }
            }
        }
        // Duration + planned resolution (§1.2 defaults + CLOCK span rule).
        let mut planned_seconds = planned_seconds;
        let duration_mode = duration_mode.unwrap_or({
            if planned_seconds.is_some() {
                DurationMode::Timed
            } else if start_minutes.is_some() && end_minutes.is_some() {
                // §1.2: CLOCK with both start & end defaults to TIMED; the
                // planned duration derives from the span.
                DurationMode::Timed
            } else {
                DurationMode::OpenEnded
            }
        });
        match duration_mode {
            DurationMode::Timed => {
                if planned_seconds.is_none() && start_minutes.is_some() && end_minutes.is_some() {
                    // Derive from the span, supporting cross-midnight.
                    let mut span = end_minutes.unwrap() - start_minutes.unwrap();
                    if span <= 0 {
                        span += 24 * 60;
                    }
                    planned_seconds = Some(span * 60);
                }
                match planned_seconds {
                    Some(v) if v >= 60 => {}
                    _ => {
                        return Err(precondition_failed(
                            "TIMED routines require planned_seconds >= 60 (or a start–end span)",
                        ))
                    }
                }
            }
            DurationMode::OpenEnded | DurationMode::Instant => {
                if planned_seconds.is_some() {
                    return Err(precondition_failed(
                        "OPEN_ENDED / INSTANT routines require planned_seconds = null",
                    ));
                }
            }
        }
        if let Some(interval) = ping_interval_seconds {
            let (lo, hi) = ping_interval_bounds();
            if !(lo..=hi).contains(&interval) {
                return Err(precondition_failed(format!(
                    "ping_interval_seconds must be {lo}–{hi} (got {interval})"
                )));
            }
        }
        if let Some(prewarn) = prewarn_seconds {
            if !(crate::settings::PREWARN_BOUNDS.0..=crate::settings::PREWARN_BOUNDS.1)
                .contains(&prewarn)
            {
                return Err(precondition_failed(format!(
                    "prewarn_seconds must be 0–600 (got {prewarn})"
                )));
            }
        }
        // §1.2: resolved prewarn < resolved ping interval (non-INSTANT).
        if duration_mode != DurationMode::Instant {
            let interval = ping_interval_seconds.unwrap_or(self.settings.default_ping_interval);
            let prewarn = prewarn_seconds.unwrap_or(self.settings.default_prewarn);
            if prewarn >= interval {
                return Err(precondition_failed(format!(
                    "resolved prewarn_seconds ({prewarn}) must be < resolved ping_interval_seconds ({interval})"
                )));
            }
        }
        let window_remind_minutes = match window_remind_minutes {
            Some(v) => {
                if !(0..=120).contains(&v) {
                    return Err(precondition_failed(format!(
                        "window_remind_minutes must be 0–120 (got {v})"
                    )));
                }
                Some(v)
            }
            // §1.2: default 10 when anchored.
            None if anchor_basis != AnchorBasis::Unanchored => Some(10),
            None => None,
        };
        Ok(RoutineTemplate {
            id: uuid::Uuid::new_v4().to_string(),
            title,
            kind,
            days_mask,
            interval_days,
            cadence_mode,
            next_due_date,
            anchor_basis,
            start_time_local,
            end_time_local,
            wake_offset_seconds,
            duration_mode,
            planned_seconds,
            ping_interval_seconds,
            prewarn_seconds,
            window_remind_minutes,
            on_unfinished,
            preset_tag,
            enabled,
            created_at: self.now_wall(),
        })
    }

    /// `CREATE_ROUTINE` — §1.2/§5.2.
    fn create_routine(&mut self, p: CreateRoutinePayload) -> EngineResult<Value> {
        let t = self.resolve_template(
            &p.title,
            p.kind,
            p.days_mask,
            p.interval_days,
            p.cadence_mode.unwrap_or(CadenceMode::FromCompletion),
            p.next_due_date,
            p.anchor_basis.unwrap_or(AnchorBasis::Unanchored),
            p.start_time_local,
            p.end_time_local,
            p.wake_offset_seconds,
            p.duration_mode,
            p.planned_seconds,
            p.ping_interval_seconds,
            p.prewarn_seconds,
            p.window_remind_minutes,
            p.on_unfinished.unwrap_or(OnUnfinished::SkipClean),
            p.preset_tag,
            p.enabled.unwrap_or(true),
        )?;
        self.store.insert_routine_template(&t)?;
        self.emit(
            ev::ROUTINE_CREATED,
            Some(&t.id),
            json!({"title": t.title, "kind": t.kind.as_str(),
                   "anchor_basis": t.anchor_basis.as_str(),
                   "duration_mode": t.duration_mode.as_str()}),
        )?;
        let id = t.id.clone();
        // §1.3 MAY: a new/enabled template matching today materializes for
        // the current Day immediately (guarded by UNIQUE(template_id, day_id)).
        if let Some(day) = self.day.clone() {
            if t.enabled && self.template_matches_local_today(&t) {
                self.materialize_one(&t, &day)?;
            }
        }
        Ok(json!({"template_id": id}))
    }

    /// `UPDATE_ROUTINE` — §5.2. Absent fields are unchanged; JSON null
    /// clears nullable columns; the result is re-validated as a whole.
    fn update_routine(&mut self, p: UpdateRoutinePayload) -> EngineResult<Value> {
        let Some(old) = self.store.routine_template_by_id(&p.template_id)? else {
            return Err(not_found(format!(
                "routine template {} not found",
                p.template_id
            )));
        };
        let t = self.resolve_template(
            p.title.as_deref().unwrap_or(&old.title),
            p.kind.unwrap_or(old.kind),
            p.days_mask.unwrap_or(old.days_mask),
            p.interval_days.unwrap_or(old.interval_days),
            p.cadence_mode.unwrap_or(old.cadence_mode),
            p.next_due_date.clone().unwrap_or_else(|| old.next_due_date.clone()),
            p.anchor_basis.unwrap_or(old.anchor_basis),
            p.start_time_local
                .clone()
                .unwrap_or_else(|| old.start_time_local.clone()),
            p.end_time_local
                .clone()
                .unwrap_or_else(|| old.end_time_local.clone()),
            p.wake_offset_seconds
                .unwrap_or(old.wake_offset_seconds),
            p.duration_mode.or(Some(old.duration_mode)),
            p.planned_seconds.unwrap_or(old.planned_seconds),
            p.ping_interval_seconds
                .unwrap_or(old.ping_interval_seconds),
            p.prewarn_seconds.unwrap_or(old.prewarn_seconds),
            p.window_remind_minutes
                .unwrap_or(old.window_remind_minutes),
            p.on_unfinished.unwrap_or(old.on_unfinished),
            p.preset_tag
                .clone()
                .unwrap_or_else(|| old.preset_tag.clone()),
            p.enabled.unwrap_or(old.enabled),
        )?;
        let mut t = t;
        t.id = old.id.clone();
        t.created_at = old.created_at;
        self.store.update_routine_template(&t)?;
        let was_enabled = old.enabled;
        let now_enabled = t.enabled;
        self.emit(
            ev::ROUTINE_UPDATED,
            Some(&t.id),
            json!({"title": t.title, "enabled": t.enabled}),
        )?;
        // §1.3 MAY: enabling a template that matches today materializes it
        // for the current Day. Already-materialized instances are untouched
        // (R2 — instances are self-contained).
        if let Some(day) = self.day.clone() {
            if now_enabled && !was_enabled && self.template_matches_local_today(&t) {
                self.materialize_one(&t, &day)?;
            }
        }
        Ok(json!({"template_id": t.id, "enabled": t.enabled}))
    }

    /// `DELETE_ROUTINE` — R3: cascade-delete UPCOMING instances on open
    /// days; retain resolved instances for history (template_id = NULL).
    fn delete_routine(&mut self, p: DeleteRoutinePayload) -> EngineResult<Value> {
        let Some(t) = self.store.routine_template_by_id(&p.template_id)? else {
            return Err(not_found(format!(
                "routine template {} not found",
                p.template_id
            )));
        };
        let upcoming = self.store.delete_upcoming_routine_instances(&t.id)?;
        self.store.orphan_routine_instances(&t.id)?;
        self.store
            .delete_checklist_for_parent(ChecklistParent::RoutineTemplate, &t.id)?;
        self.store.delete_routine_template(&t.id)?;
        self.emit(
            ev::ROUTINE_DELETED,
            Some(&t.id),
            json!({"title": t.title, "upcoming_instances_removed": upcoming}),
        )?;
        Ok(json!({"deleted": true, "upcoming_instances_removed": upcoming}))
    }

    /// §1.3 matching rule for WAKE materialization: WEEKLY matches the local
    /// weekday at `day.started_at`; EVERY_N_DAYS matches when
    /// `next_due_date <= local date of day.started_at`.
    fn template_matches_day(&self, t: &RoutineTemplate, day: &Day) -> bool {
        match t.kind {
            RoutineKind::Weekly => t
                .days_mask
                .map_or(false, |m| m & self.local_weekday_bit(day.started_at) != 0),
            RoutineKind::EveryNDays => {
                let today = self.local_date_string(day.started_at);
                t.next_due_date.as_deref().is_some_and(|d| d <= &today)
            }
        }
    }

    /// §1.3 MAY-path matching (mid-day create/enable): the local date of
    /// *now*, not of the day anchor (a long rolling day crossing midnight
    /// still counts as "today" in the civil sense). Documented in IPC.md.
    fn template_matches_local_today(&self, t: &RoutineTemplate) -> bool {
        let today = self.local_date_string(self.now_wall());
        match t.kind {
            RoutineKind::Weekly => {
                let bit = self.local_weekday_bit(self.now_wall());
                t.days_mask.map_or(false, |m| m & bit != 0)
            }
            RoutineKind::EveryNDays => t.next_due_date.as_deref().is_some_and(|d| d <= &today),
        }
    }

    /// `WAKE` materialization sweep (§1.3) — runs inside the WAKE
    /// transaction. Per-template failures surface as `ERROR` events and
    /// never abort the day open.
    fn materialize_routines_for_day(&mut self, day: &Day) -> EngineResult<()> {
        let templates = match self.store.routine_templates() {
            Ok(list) => list,
            Err(e) => {
                self.report_error("materialize_templates", &e);
                return Ok(());
            }
        };
        for t in templates {
            if !t.enabled || !self.template_matches_day(&t, day) {
                continue;
            }
            if let Err(e) = self.materialize_one(&t, day) {
                self.report_error("materialize_routine", &e);
            }
        }
        Ok(())
    }

    /// Materialize one template for one day (idempotent via the
    /// `UNIQUE(template_id, day_id)` guard). Copies RECURRING checklist
    /// items (unchecked) and MOVES queued ONE_OFF items onto the instance
    /// (§3.3). Resolved cadence fields are copied now (R2).
    fn materialize_one(&mut self, t: &RoutineTemplate, day: &Day) -> EngineResult<()> {
        let existing = self
            .store
            .routine_instances_for_day(&day.id)?
            .iter()
            .any(|i| i.template_id.as_deref() == Some(t.id.as_str()));
        if existing {
            return Ok(());
        }
        let now = self.now_wall();
        // Resolve the anchor (§1.1/§1.3, R6 for WIND_DOWN null offset).
        let target_start_at = match t.anchor_basis {
            AnchorBasis::Unanchored => None,
            AnchorBasis::Clock => {
                let minutes =
                    Self::parse_hhmm(t.start_time_local.as_deref().unwrap_or("00:00"))
                        .unwrap_or(0);
                let date = self.local_date(day.started_at);
                let naive = date
                    .and_hms_opt(
                        (minutes / 60) as u32,
                        (minutes % 60) as u32,
                        0,
                    )
                    .ok_or_else(|| precondition_failed("invalid local start time"))?;
                Some(self.local_naive_to_utc(naive))
            }
            AnchorBasis::AfterWake => Some(
                day.started_at
                    + chrono::Duration::seconds(t.wake_offset_seconds.unwrap_or(0)),
            ),
            AnchorBasis::WindDown => t
                .wake_offset_seconds
                .map(|off| day.started_at + chrono::Duration::seconds(off)),
        };
        let inst = RoutineInstance {
            id: uuid::Uuid::new_v4().to_string(),
            template_id: Some(t.id.clone()),
            day_id: day.id.clone(),
            title: t.title.clone(),
            anchor_basis: t.anchor_basis,
            target_start_at,
            start_time_local: t.start_time_local.clone(),
            end_time_local: t.end_time_local.clone(),
            duration_mode: t.duration_mode,
            planned_seconds: t.planned_seconds,
            ping_interval_seconds: Some(
                t.ping_interval_seconds
                    .unwrap_or(self.settings.default_ping_interval),
            ),
            prewarn_seconds: Some(t.prewarn_seconds.unwrap_or(self.settings.default_prewarn)),
            window_remind_minutes: t.window_remind_minutes,
            on_unfinished: t.on_unfinished,
            preset_tag: t.preset_tag.clone(),
            state: InstanceState::Upcoming,
            block_id: None,
            window_notified_at: None,
            created_at: now,
        };
        self.store.insert_routine_instance(&inst)?;
        // §3.3: RECURRING items copy (unchecked)…
        self.copy_checklist(
            ChecklistParent::RoutineTemplate,
            &t.id,
            ChecklistParent::RoutineInstance,
            &inst.id,
            false,
            Some(ChecklistScope::Recurring),
        )?;
        // …queued ONE_OFF items MOVE onto this occurrence only.
        self.store.move_checklist_one_offs(
            ChecklistParent::RoutineTemplate,
            &t.id,
            ChecklistParent::RoutineInstance,
            &inst.id,
        )?;
        // §1.3 FIXED_CADENCE: advance past today (phase-preserving; never
        // generates duplicate backlog rows across offline gaps).
        let mut next_due_payload = serde_json::Value::Null;
        if t.kind == RoutineKind::EveryNDays && t.cadence_mode == CadenceMode::FixedCadence {
            let mut t2 = t.clone();
            if let (Some(due), Some(interval)) = (t2.next_due_date.clone(), t2.interval_days) {
                let today = self.local_date(day.started_at);
                let mut date = chrono::NaiveDate::parse_from_str(&due, "%Y-%m-%d")
                    .map_err(|e| precondition_failed(format!("bad next_due_date: {e}")))?;
                while date <= today {
                    date += chrono::Duration::days(interval);
                }
                let s = date.format("%Y-%m-%d").to_string();
                next_due_payload = json!(s);
                t2.next_due_date = Some(s);
                self.store.update_routine_template(&t2)?;
            }
        }
        self.emit(
            ev::ROUTINE_MATERIALIZED,
            Some(&inst.id),
            json!({"template_id": t.id, "title": inst.title,
                   "target_start_at": inst.target_start_at,
                   "next_due_date": next_due_payload}),
        )?;
        Ok(())
    }

    /// §1.3 SLEEP cleanup: unstarted UPCOMING instances resolve silently;
    /// QUEUE_DEBT instances convert into a FLOATING/PARKED obligation for
    /// the next day's triage (postpone_count 0 — first-generation debt).
    fn resolve_upcoming_routines_at_sleep(&mut self, day: &Day) -> EngineResult<()> {
        let instances = self.store.routine_instances_for_day(&day.id)?;
        for mut inst in instances {
            if inst.state != InstanceState::Upcoming {
                continue;
            }
            if inst.on_unfinished == OnUnfinished::QueueDebt {
                let floating = self.store.count_obligations(ObligationState::Floating)?;
                let o = Obligation {
                    id: uuid::Uuid::new_v4().to_string(),
                    title: inst.title.clone(),
                    remaining_seconds: inst.planned_seconds,
                    preset_tag: inst.preset_tag.clone(),
                    postpone_count: 0,
                    state: if floating >= self.settings.max_floating {
                        ObligationState::Parked
                    } else {
                        ObligationState::Floating
                    },
                    // Deliberately NOT stamped: this debt must surface in the
                    // NEXT day's triage (§6.8).
                    triaged_day_id: None,
                    created_at: self.now_wall(),
                    resolved_at: None,
                };
                self.store.insert_obligation(&o)?;
                self.emit(
                    ev::OBLIGATION_CREATED,
                    Some(&o.id),
                    json!({"title": o.title, "remaining_seconds": o.remaining_seconds,
                           "state": o.state.as_str(), "via": "routine_sleep"}),
                )?;
            }
            inst.state = InstanceState::Skipped;
            self.store.update_routine_instance(&inst)?;
            self.emit(
                ev::ROUTINE_SKIPPED,
                Some(&inst.id),
                json!({"reason": "sleep", "title": inst.title}),
            )?;
        }
        Ok(())
    }

    /// `START_ROUTINE` — §1.3/§4.1: creates + starts the block linked via
    /// `routine_instance.block_id`. P7 preserved: never automatic.
    fn start_routine(&mut self, p: StartRoutinePayload) -> EngineResult<Value> {
        let day = self.require_open_day()?;
        let Some(mut inst) = self.store.routine_instance_by_id(&p.instance_id)? else {
            return Err(not_found(format!(
                "routine instance {} not found",
                p.instance_id
            )));
        };
        if inst.state != InstanceState::Upcoming {
            return Err(invalid_state(format!(
                "START_ROUTINE requires UPCOMING (got {})",
                inst.state.as_str()
            )));
        }
        // §1.3: INSTANT routines are cue/check-off only.
        if inst.duration_mode == DurationMode::Instant {
            return Err(precondition_failed(
                "INSTANT routines cannot occupy the focus slot (use COMPLETE_ROUTINE)",
            ));
        }
        if self.triage_gate_closed() {
            return Err(triage_required("day-start triage is open (§6.8)"));
        }
        let switch = p.switch_if_occupied.unwrap_or(false);
        match self.block.is_some() {
            true if !switch => {
                return Err(precondition_failed(
                    "a block already occupies the slot (pass switch_if_occupied: true)",
                ))
            }
            true => self.resolve_slot_for_switch()?,
            false => {}
        }
        // R2: the instance carries resolved cadence fields.
        let interval = self.settings.default_ping_interval;
        let prewarn = self.settings.default_prewarn;
        let spec = NewBlockSpec {
            title: inst.title.clone(),
            planned_seconds: inst.planned_seconds,
            on_unfinished: inst.on_unfinished,
            preset_tag: inst.preset_tag.clone(),
            interval,
            prewarn,
        };
        let mut b = self.build_block(&day.id, &spec, 0, None);
        self.store.insert_block(&b)?;
        self.activate_fresh_block(&mut b)?;
        self.persist_block(&b)?;
        self.block = Some(b.clone());
        // §3.3: the instance's checklist travels onto the block, preserving
        // checked state.
        self.copy_checklist(
            ChecklistParent::RoutineInstance,
            &inst.id,
            ChecklistParent::Block,
            &b.id,
            true,
            None,
        )?;
        inst.state = InstanceState::Started;
        inst.block_id = Some(b.id.clone());
        self.store.update_routine_instance(&inst)?;
        self.emit(
            ev::BLOCK_CREATED,
            Some(&b.id),
            json!({"title": b.title, "planned_seconds": b.planned_seconds,
                   "routine_instance_id": inst.id, "preset_tag": b.preset_tag}),
        )?;
        self.emit(
            ev::BLOCK_STARTED,
            Some(&b.id),
            json!({"started_at": b.started_at, "routine_instance_id": inst.id}),
        )?;
        Ok(json!({"block_id": b.id, "instance_id": inst.id, "started": true}))
    }

    /// `COMPLETE_ROUTINE` — §1.3: INSTANT instances complete directly
    /// without occupying the focus slot; advances FROM_COMPLETION cadence.
    fn complete_routine(&mut self, p: CompleteRoutinePayload) -> EngineResult<Value> {
        let _ = self.require_open_day()?;
        let Some(mut inst) = self.store.routine_instance_by_id(&p.instance_id)? else {
            return Err(not_found(format!(
                "routine instance {} not found",
                p.instance_id
            )));
        };
        if inst.state != InstanceState::Upcoming {
            return Err(invalid_state(format!(
                "COMPLETE_ROUTINE requires UPCOMING (got {})",
                inst.state.as_str()
            )));
        }
        if inst.duration_mode != DurationMode::Instant {
            return Err(precondition_failed(
                "COMPLETE_ROUTINE requires an INSTANT routine (start timed/open-ended ones instead)",
            ));
        }
        inst.state = InstanceState::Completed;
        self.store.update_routine_instance(&inst)?;
        let next_due = self.advance_from_completion(&inst)?;
        self.emit(
            ev::ROUTINE_COMPLETED,
            Some(&inst.id),
            json!({"title": inst.title, "next_due_date": next_due}),
        )?;
        Ok(json!({"instance_id": inst.id, "completed": true}))
    }

    /// `SKIP_ROUTINE` — §4.2: no confirmation, no failure styling.
    /// QUEUE_DEBT instances convert into an obligation (the unfinished
    /// trait governs skips exactly like every other unfinished ending);
    /// explicit skip also advances `FROM_COMPLETION` cadence (R4) so a
    /// consciously skipped chore stops nagging daily.
    fn skip_routine(&mut self, p: SkipRoutinePayload) -> EngineResult<Value> {
        let day = self.require_open_day()?;
        let Some(mut inst) = self.store.routine_instance_by_id(&p.instance_id)? else {
            return Err(not_found(format!(
                "routine instance {} not found",
                p.instance_id
            )));
        };
        if inst.state != InstanceState::Upcoming {
            return Err(invalid_state(format!(
                "SKIP_ROUTINE requires UPCOMING (got {})",
                inst.state.as_str()
            )));
        }
        let mut queued = None;
        if inst.on_unfinished == OnUnfinished::QueueDebt {
            let floating = self.store.count_obligations(ObligationState::Floating)?;
            let o = Obligation {
                id: uuid::Uuid::new_v4().to_string(),
                title: inst.title.clone(),
                remaining_seconds: inst.planned_seconds,
                preset_tag: inst.preset_tag.clone(),
                postpone_count: 0,
                state: if floating >= self.settings.max_floating {
                    ObligationState::Parked
                } else {
                    ObligationState::Floating
                },
                // §6.2 mid-day creation: never re-closes the triage gate.
                triaged_day_id: day.triage_completed_at.map(|_| day.id.clone()),
                created_at: self.now_wall(),
                resolved_at: None,
            };
            self.store.insert_obligation(&o)?;
            self.emit(
                ev::OBLIGATION_CREATED,
                Some(&o.id),
                json!({"title": o.title, "remaining_seconds": o.remaining_seconds,
                       "state": o.state.as_str(), "via": "routine_skip"}),
            )?;
            queued = Some(o.id);
        }
        inst.state = InstanceState::Skipped;
        self.store.update_routine_instance(&inst)?;
        let next_due = self.advance_from_completion(&inst)?;
        self.emit(
            ev::ROUTINE_SKIPPED,
            Some(&inst.id),
            json!({"title": inst.title, "obligation_id": queued,
                   "next_due_date": next_due}),
        )?;
        Ok(json!({"instance_id": inst.id, "skipped": true, "obligation_id": queued}))
    }

    /// §1.3 `EVERY_N_DAYS` + `FROM_COMPLETION` advancement (also fires for
    /// explicit skips per R4): `next_due_date = local_today + interval_days`.
    /// Returns the new `next_due_date` (JSON null when not applicable).
    fn advance_from_completion(&mut self, inst: &RoutineInstance) -> EngineResult<Value> {
        let Some(tid) = inst.template_id.clone() else {
            return Ok(serde_json::Value::Null);
        };
        let Some(mut t) = self.store.routine_template_by_id(&tid)? else {
            return Ok(serde_json::Value::Null);
        };
        if t.kind != RoutineKind::EveryNDays || t.cadence_mode != CadenceMode::FromCompletion {
            return Ok(serde_json::Value::Null);
        }
        let Some(interval) = t.interval_days else {
            return Ok(serde_json::Value::Null);
        };
        let today = self.local_today();
        let date = today + chrono::Duration::days(interval);
        let s = date.format("%Y-%m-%d").to_string();
        t.next_due_date = Some(s.clone());
        self.store.update_routine_template(&t)?;
        Ok(json!(s))
    }

    /// §1.3 linked-block resolution — called from `finish_terminal` for
    /// every block that reaches a terminal state.
    pub(crate) fn resolve_routine_link(&mut self, b: &Block) -> EngineResult<()> {
        let Some(mut inst) = self.store.routine_instance_by_block(&b.id)? else {
            return Ok(());
        };
        match b.state {
            BlockState::Completed => {
                inst.state = InstanceState::Completed;
                self.store.update_routine_instance(&inst)?;
                let next_due = self.advance_from_completion(&inst)?;
                self.emit(
                    ev::ROUTINE_COMPLETED,
                    Some(&inst.id),
                    json!({"block_id": b.id, "next_due_date": next_due}),
                )?;
            }
            BlockState::Dropped => {
                if b.started_at.is_none() {
                    // §1.3: DROPPED from PENDING (§6.10 revert) — the
                    // instance goes back to UPCOMING.
                    inst.state = InstanceState::Upcoming;
                    inst.block_id = None;
                } else {
                    inst.state = InstanceState::Skipped;
                }
                self.store.update_routine_instance(&inst)?;
                self.emit(
                    ev::ROUTINE_SKIPPED,
                    Some(&inst.id),
                    json!({"reason": "block_dropped", "block_id": b.id}),
                )?;
            }
            // §1.3: POSTPONED — instance remains STARTED; any debt is the
            // obligation created by the postpone path.
            _ => {}
        }
        Ok(())
    }

    // =====================================================================
    // v2 §2.2 — periodic alerts ("nudges")
    // =====================================================================

    fn validate_alert_label(label: &str) -> EngineResult<String> {
        let l = label.trim().to_string();
        if l.is_empty() || l.chars().count() > 80 {
            return Err(precondition_failed("label must be 1–80 characters"));
        }
        Ok(l)
    }

    /// `CREATE_ALERT` — §2.2. Anchoring: OPEN day → `next_due = now +
    /// interval`; CLOSED day → null (anchored on next WAKE).
    fn create_alert(&mut self, p: CreateAlertPayload) -> EngineResult<Value> {
        let label = Self::validate_alert_label(&p.label)?;
        if !(60..=86_400).contains(&p.interval_seconds) {
            return Err(precondition_failed(format!(
                "interval_seconds must be 60–86400 (got {})",
                p.interval_seconds
            )));
        }
        for (field, v) in [
            ("active_start_local", &p.active_start_local),
            ("active_end_local", &p.active_end_local),
        ] {
            if let Some(hhmm) = v.as_deref() {
                if Self::parse_hhmm(hhmm).is_none() {
                    return Err(precondition_failed(format!(
                        "{field} must be HH:MM (00:00–23:59)"
                    )));
                }
            }
        }
        let now = self.now_wall();
        let a = PeriodicAlert {
            id: uuid::Uuid::new_v4().to_string(),
            label,
            interval_seconds: p.interval_seconds,
            active_start_local: p.active_start_local,
            active_end_local: p.active_end_local,
            next_due_at: self.day.is_some().then(|| {
                now + chrono::Duration::seconds(p.interval_seconds)
            }),
            pending_since: None,
            enabled: true,
            last_ack_at: None,
            created_at: now,
        };
        self.store.insert_periodic_alert(&a)?;
        let id = a.id.clone();
        self.alerts.push(a.clone());
        self.emit(
            ev::ALERT_CREATED,
            Some(&id),
            json!({"label": a.label, "interval_seconds": a.interval_seconds,
                   "next_due_at": a.next_due_at}),
        )?;
        Ok(json!({"alert_id": id}))
    }

    /// `UPDATE_ALERT` — §5.2. Enabling (false → true) anchors on an OPEN
    /// day; disabling clears any pending notice (R9 note 5).
    fn update_alert(&mut self, p: UpdateAlertPayload) -> EngineResult<Value> {
        let pos = self
            .alerts
            .iter()
            .position(|a| a.id == p.alert_id)
            .ok_or_else(|| not_found(format!("alert {} not found", p.alert_id)))?;
        let mut a = self.alerts[pos].clone();
        if let Some(label) = p.label {
            a.label = Self::validate_alert_label(&label)?;
        }
        if let Some(interval) = p.interval_seconds {
            if !(60..=86_400).contains(&interval) {
                return Err(precondition_failed(format!(
                    "interval_seconds must be 60–86400 (got {interval})"
                )));
            }
            a.interval_seconds = interval;
        }
        if let Some(start) = p.active_start_local.clone() {
            if let Some(hhmm) = start.as_deref() {
                if Self::parse_hhmm(hhmm).is_none() {
                    return Err(precondition_failed(
                        "active_start_local must be HH:MM (00:00–23:59)",
                    ));
                }
            }
            a.active_start_local = start;
        }
        if let Some(end) = p.active_end_local.clone() {
            if let Some(hhmm) = end.as_deref() {
                if Self::parse_hhmm(hhmm).is_none() {
                    return Err(precondition_failed(
                        "active_end_local must be HH:MM (00:00–23:59)",
                    ));
                }
            }
            a.active_end_local = end;
        }
        if let Some(enabled) = p.enabled {
            let was_enabled = a.enabled;
            a.enabled = enabled;
            if enabled && !was_enabled {
                // §2.2: false → true anchors like CREATE_ALERT.
                a.next_due_at = self.day.is_some().then(|| {
                    self.now_wall() + chrono::Duration::seconds(a.interval_seconds)
                });
            }
            if !enabled {
                a.pending_since = None;
            }
        }
        self.store.update_periodic_alert(&a)?;
        self.alerts[pos] = a.clone();
        self.emit(
            ev::ALERT_UPDATED,
            Some(&a.id),
            json!({"label": a.label, "interval_seconds": a.interval_seconds,
                   "enabled": a.enabled, "next_due_at": a.next_due_at}),
        )?;
        Ok(json!({"alert_id": a.id, "enabled": a.enabled}))
    }

    /// `DELETE_ALERT` — §2.2.
    fn delete_alert(&mut self, p: DeleteAlertPayload) -> EngineResult<Value> {
        let pos = self
            .alerts
            .iter()
            .position(|a| a.id == p.alert_id)
            .ok_or_else(|| not_found(format!("alert {} not found", p.alert_id)))?;
        let a = self.alerts.remove(pos);
        self.store.delete_periodic_alert(&a.id)?;
        self.emit(
            ev::ALERT_DELETED,
            Some(&a.id),
            json!({"label": a.label}),
        )?;
        Ok(json!({"deleted": true}))
    }

    /// `ACK_ALERT` (Done) — §2.2: clears the pending notice and RE-ARMS;
    /// the alert never closes permanently.
    fn ack_alert(&mut self, p: AckAlertPayload) -> EngineResult<Value> {
        let pos = self
            .alerts
            .iter()
            .position(|a| a.id == p.alert_id)
            .ok_or_else(|| not_found(format!("alert {} not found", p.alert_id)))?;
        let mut a = self.alerts[pos].clone();
        if !a.enabled {
            return Err(precondition_failed("alert is disabled"));
        }
        let now = self.now_wall();
        a.pending_since = None;
        a.last_ack_at = Some(now);
        a.next_due_at = Some(now + chrono::Duration::seconds(a.interval_seconds));
        self.store.update_periodic_alert(&a)?;
        self.alerts[pos] = a.clone();
        self.emit(
            ev::ALERT_ACKED,
            Some(&a.id),
            json!({"label": a.label, "next_due_at": a.next_due_at}),
        )?;
        Ok(json!({"alert_id": a.id, "acked": true}))
    }

    /// `SNOOZE_ALERT` — §2.2: clears the pending notice, delays the next
    /// due by `seconds` (default 300, range 60..=3600).
    fn snooze_alert(&mut self, p: SnoozeAlertPayload) -> EngineResult<Value> {
        let pos = self
            .alerts
            .iter()
            .position(|a| a.id == p.alert_id)
            .ok_or_else(|| not_found(format!("alert {} not found", p.alert_id)))?;
        let mut a = self.alerts[pos].clone();
        if !a.enabled {
            return Err(precondition_failed("alert is disabled"));
        }
        let seconds = p.seconds.unwrap_or(300);
        if !(60..=3_600).contains(&seconds) {
            return Err(precondition_failed(format!(
                "snooze seconds must be 60–3600 (got {seconds})"
            )));
        }
        let now = self.now_wall();
        a.pending_since = None;
        a.next_due_at = Some(now + chrono::Duration::seconds(seconds));
        self.store.update_periodic_alert(&a)?;
        self.alerts[pos] = a.clone();
        self.emit(
            ev::ALERT_SNOOZED,
            Some(&a.id),
            json!({"label": a.label, "seconds": seconds,
                   "next_due_at": a.next_due_at}),
        )?;
        Ok(json!({"alert_id": a.id, "snoozed": true, "seconds": seconds}))
    }

    // =====================================================================
    // v2 §3 — checklists
    // =====================================================================

    /// §3.3 checklist copy (lineage travel). `preserve_checked` false
    /// re-arms items (template → instance materialization); `only_scope`
    /// filters to one scope. Returns the copied count.
    fn copy_checklist(
        &mut self,
        from_kind: ChecklistParent,
        from_id: &str,
        to_kind: ChecklistParent,
        to_id: &str,
        preserve_checked: bool,
        only_scope: Option<ChecklistScope>,
    ) -> EngineResult<usize> {
        let items = self.store.checklist_items(from_kind, from_id)?;
        let mut n = 0usize;
        for item in items {
            if let Some(scope) = only_scope {
                if item.scope != scope {
                    continue;
                }
            }
            let copy = ChecklistItem {
                id: uuid::Uuid::new_v4().to_string(),
                parent_kind: to_kind,
                parent_id: to_id.to_string(),
                label: item.label.clone(),
                scope: item.scope,
                checked: preserve_checked && item.checked,
                sort_order: item.sort_order,
                created_at: self.now_wall(),
            };
            self.store.insert_checklist_item(&copy)?;
            n += 1;
        }
        Ok(n)
    }

    /// `ADD_CHECKLIST_ITEM` — §3.3: optional, editable post-creation.
    /// `RECURRING` scope is valid only on templates (R8-adjacent rule).
    fn add_checklist_item(&mut self, p: AddChecklistItemPayload) -> EngineResult<Value> {
        let label = p.label.trim().to_string();
        if label.is_empty() || label.chars().count() > 120 {
            return Err(precondition_failed("label must be 1–120 characters"));
        }
        let scope = p.scope.unwrap_or(ChecklistScope::OneOff);
        if scope == ChecklistScope::Recurring && p.parent_kind != ChecklistParent::RoutineTemplate
        {
            return Err(invalid_payload(
                "RECURRING checklist scope is valid only on ROUTINE_TEMPLATE",
            ));
        }
        // Parent must exist and be in an addable state (§3.3).
        match p.parent_kind {
            ChecklistParent::RoutineTemplate => {
                if self.store.routine_template_by_id(&p.parent_id)?.is_none() {
                    return Err(not_found(format!(
                        "routine template {} not found",
                        p.parent_id
                    )));
                }
            }
            ChecklistParent::RoutineInstance => {
                let Some(inst) = self.store.routine_instance_by_id(&p.parent_id)? else {
                    return Err(not_found(format!(
                        "routine instance {} not found",
                        p.parent_id
                    )));
                };
                if !matches!(inst.state, InstanceState::Upcoming | InstanceState::Started) {
                    return Err(precondition_failed(format!(
                        "checklist items cannot be added to a {} routine instance",
                        inst.state.as_str()
                    )));
                }
            }
            ChecklistParent::Block => {
                let Some(b) = self.store.block_by_id(&p.parent_id)? else {
                    return Err(not_found(format!("block {} not found", p.parent_id)));
                };
                if b.state.is_terminal() {
                    return Err(precondition_failed(format!(
                        "checklist items cannot be added to a {} block",
                        b.state.as_str()
                    )));
                }
            }
            ChecklistParent::Obligation => {
                let Some(o) = self.store.obligation_by_id(&p.parent_id)? else {
                    return Err(not_found(format!(
                        "obligation {} not found",
                        p.parent_id
                    )));
                };
                if !o.state.is_open() {
                    return Err(precondition_failed(format!(
                        "checklist items cannot be added to a {} obligation",
                        o.state.as_str()
                    )));
                }
            }
        }
        let sort_order = self
            .store
            .checklist_items(p.parent_kind, &p.parent_id)?
            .last()
            .map(|i| i.sort_order + 1)
            .unwrap_or(0);
        let item = ChecklistItem {
            id: uuid::Uuid::new_v4().to_string(),
            parent_kind: p.parent_kind,
            parent_id: p.parent_id,
            label,
            scope,
            checked: false,
            sort_order,
            created_at: self.now_wall(),
        };
        self.store.insert_checklist_item(&item)?;
        self.emit(
            ev::CHECKLIST_ITEM_ADDED,
            Some(&item.id),
            json!({"parent_kind": item.parent_kind.as_str(), "parent_id": item.parent_id,
                   "label": item.label, "scope": item.scope.as_str()}),
        )?;
        Ok(json!({"item_id": item.id}))
    }

    /// `TOGGLE_CHECKLIST_ITEM` — §3.3: rejected on templates and terminal
    /// blocks (never a completion gate, P6).
    fn toggle_checklist_item(&mut self, p: ToggleChecklistItemPayload) -> EngineResult<Value> {
        let Some(mut item) = self.store.checklist_item_by_id(&p.item_id)? else {
            return Err(not_found(format!("checklist item {} not found", p.item_id)));
        };
        match item.parent_kind {
            ChecklistParent::RoutineTemplate => {
                return Err(precondition_failed(
                    "template checklist items cannot be toggled (only materialized copies)",
                ));
            }
            ChecklistParent::RoutineInstance => {
                let Some(inst) = self.store.routine_instance_by_id(&item.parent_id)? else {
                    return Err(not_found("routine instance not found"));
                };
                if !matches!(inst.state, InstanceState::Upcoming | InstanceState::Started) {
                    return Err(precondition_failed("routine instance is already resolved"));
                }
            }
            ChecklistParent::Block => {
                let Some(b) = self.store.block_by_id(&item.parent_id)? else {
                    return Err(not_found("block not found"));
                };
                if b.state.is_terminal() {
                    return Err(precondition_failed("block is terminal"));
                }
            }
            ChecklistParent::Obligation => {
                let Some(o) = self.store.obligation_by_id(&item.parent_id)? else {
                    return Err(not_found("obligation not found"));
                };
                if !o.state.is_open() {
                    return Err(precondition_failed("obligation is resolved"));
                }
            }
        }
        item.checked = p.checked;
        self.store.update_checklist_item(&item)?;
        self.emit(
            ev::CHECKLIST_ITEM_TOGGLED,
            Some(&item.id),
            json!({"checked": item.checked, "label": item.label}),
        )?;
        Ok(json!({"item_id": item.id, "checked": item.checked}))
    }

    /// `DELETE_CHECKLIST_ITEM` — §3.3.
    fn delete_checklist_item(&mut self, p: DeleteChecklistItemPayload) -> EngineResult<Value> {
        let Some(item) = self.store.checklist_item_by_id(&p.item_id)? else {
            return Err(not_found(format!("checklist item {} not found", p.item_id)));
        };
        self.store.delete_checklist_item(&item.id)?;
        self.emit(
            ev::CHECKLIST_ITEM_DELETED,
            Some(&item.id),
            json!({"label": item.label, "parent_kind": item.parent_kind.as_str()}),
        )?;
        Ok(json!({"deleted": true}))
    }
}

/// Lineage resolution kinds (§6.10).
pub(crate) enum LineageKind {
    Complete,
    Supersede,
    Revert,
}
