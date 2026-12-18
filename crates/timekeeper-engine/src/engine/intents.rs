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

        // §3.6: re-anchor the recurring check on WAKE (overnight time does
        // not fire a stale check) and clear any stale notice.
        if let Some(rc) = self.recurring.as_mut() {
            if rc.enabled {
                rc.next_due_at = Some(now + chrono::Duration::seconds(rc.interval_seconds));
                let rc = rc.clone();
                self.store.save_recurring_check(&rc)?;
                self.recurring_notice = false;
            }
        }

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
                    self.finish_terminal(&mut b);
                    b.state = BlockState::Dropped;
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
                    let remaining = b.remaining_seconds(elapsed_now);
                    if remaining >= self.settings.min_chunk {
                        self.create_obligation_from_block(&b, elapsed_now)?;
                        self.resolve_lineage(&b, LineageKind::Supersede)?;
                        self.finish_terminal(&mut b);
                        b.state = BlockState::Postponed;
                        self.persist_block(&b)?;
                        self.emit(
                            ev::BLOCK_POSTPONED,
                            Some(&b.id),
                            json!({"remaining_seconds": remaining, "reason": "sleep"}),
                        )?;
                    } else {
                        self.resolve_lineage(&b, LineageKind::Supersede)?;
                        self.finish_terminal(&mut b);
                        b.state = BlockState::Dropped;
                        self.persist_block(&b)?;
                        self.emit(
                            ev::BLOCK_DROPPED,
                            Some(&b.id),
                            json!({"reason": "sleep_below_min_chunk"}),
                        )?;
                    }
                }
                _ => unreachable!("terminal states cannot occupy the slot"),
            }
        }

        let now = self.now_wall();
        day.ended_at = Some(now);
        day.status = DayStatus::Closed;
        day.triage_deferred_at = None;
        self.persist_day(&day)?;
        self.emit(ev::DAY_ENDED, Some(&day.id), json!({"ended_at": now}))?;
        self.day = None;
        self.recurring_notice = false;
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
        if !(60..=86_400).contains(&p.planned_seconds) {
            return Err(precondition_failed(format!(
                "planned_seconds must be >= 60 (got {})",
                p.planned_seconds
            )));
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
            json!({"title": b.title, "planned_seconds": b.planned_seconds}),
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
        self.finish_terminal(&mut b);
        b.state = BlockState::Completed;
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
                self.finish_terminal(&mut b);
                b.state = BlockState::Dropped;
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
                self.finish_terminal(&mut b);
                b.state = BlockState::Dropped;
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
        if remaining < self.settings.min_chunk {
            // §6.1: below min_chunk the postpone resolves to DROPPED with
            // zero debt (ADR-020 / ADR-005 addendum).
            self.resolve_lineage(&b, LineageKind::Supersede)?;
            self.finish_terminal(&mut b);
            b.state = BlockState::Dropped;
            self.persist_block(&b)?;
            self.emit(
                ev::BLOCK_DROPPED,
                Some(&b.id),
                json!({"reason": "below_min_chunk", "remaining_seconds": remaining}),
            )?;
            self.block = None;
            return Ok(json!({"dropped": true, "remaining_seconds": remaining}));
        }
        self.create_obligation_from_block(&b, elapsed_now)?;
        self.resolve_lineage(&b, LineageKind::Supersede)?;
        self.finish_terminal(&mut b);
        b.state = BlockState::Postponed;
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
        self.emit(
            ev::OBLIGATION_CREATED,
            Some(&o.id),
            json!({"title": o.title, "remaining_seconds": o.remaining_seconds,
                   "state": o.state.as_str(), "postpone_count": o.postpone_count}),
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
        let floor = self.settings.min_chunk.min(o.remaining_seconds);
        let target = p.seconds.clamp(floor, o.remaining_seconds);
        let previous = o.remaining_seconds;
        o.remaining_seconds = target;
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
                let floor = self.settings.min_chunk.min(o.remaining_seconds);
                let target = match p.seconds {
                    None => self
                        .settings
                        .shrink_target
                        .clamp(floor, o.remaining_seconds),
                    Some(explicit) => {
                        if !(floor..=o.remaining_seconds).contains(&explicit) {
                            return Err(precondition_failed(format!(
                                "shrink seconds must be within [{floor}, {}] (got {explicit})",
                                o.remaining_seconds
                            )));
                        }
                        explicit
                    }
                };
                let previous = o.remaining_seconds;
                o.remaining_seconds = target;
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
        self.apply_quiet_mode(p.enabled)?;
        self.emit(ev::QUIET_MODE_CHANGED, None, json!({"enabled": p.enabled}))?;
        Ok(json!({"quiet_mode": p.enabled}))
    }

    pub(crate) fn apply_quiet_mode(&mut self, enabled: bool) -> EngineResult<()> {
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
        } else if let Some(b) = self.block.clone() {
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
        Ok(())
    }

    /// `SET_RECURRING_CHECK` — §3.6: at most one instance.
    fn set_recurring_check(&mut self, p: RecurringCheckPayload) -> EngineResult<Value> {
        let existing = self.recurring.clone();
        let interval = match p.interval_seconds {
            Some(v) => {
                if !(900..=43_200).contains(&v) {
                    return Err(precondition_failed(format!(
                        "interval_seconds must be 900–43200 (got {v})"
                    )));
                }
                v
            }
            None => existing
                .as_ref()
                .map(|r| r.interval_seconds)
                .unwrap_or(3_600),
        };
        let label = p
            .label
            .clone()
            .or_else(|| existing.as_ref().map(|r| r.label.clone()))
            .unwrap_or_else(|| "Check in".to_string());
        let mut rc = existing.unwrap_or_else(|| RecurringCheck {
            id: "singleton".to_string(),
            label: label.clone(),
            interval_seconds: interval,
            next_due_at: None,
            enabled: false,
            last_ack_at: None,
        });
        rc.label = label;
        rc.interval_seconds = interval;
        rc.enabled = p.enabled;
        if p.enabled {
            // §3.6: enabling during an OPEN day initializes next_due_at.
            if self.day.is_some() {
                rc.next_due_at = Some(self.now_wall() + chrono::Duration::seconds(interval));
            }
            self.recurring_notice = false;
        } else {
            self.recurring_notice = false;
        }
        self.store.save_recurring_check(&rc)?;
        self.recurring = Some(rc.clone());
        // No dedicated §3.4 event type exists for this intent; settings-style
        // change is logged (documented extension).
        self.emit(
            ev::SETTINGS_CHANGED,
            None,
            json!({"recurring_check": {"enabled": rc.enabled, "interval_seconds": rc.interval_seconds}}),
        )?;
        Ok(json!({"enabled": rc.enabled, "interval_seconds": rc.interval_seconds}))
    }

    /// `ACK_RECURRING_CHECK` — §3.6: advances `next_due_at`, no stacking.
    fn ack_recurring_check(&mut self) -> EngineResult<Value> {
        let Some(mut rc) = self.recurring.clone() else {
            return Err(precondition_failed("no recurring check configured"));
        };
        if !rc.enabled {
            return Err(precondition_failed("recurring check is disabled"));
        }
        let now = self.now_wall();
        rc.next_due_at = Some(now + chrono::Duration::seconds(rc.interval_seconds));
        rc.last_ack_at = Some(now);
        self.store.save_recurring_check(&rc)?;
        self.recurring_notice = false;
        self.recurring = Some(rc.clone());
        self.emit(
            ev::RECURRING_CHECK_ACKED,
            None,
            json!({"next_due_at": rc.next_due_at}),
        )?;
        Ok(json!({"acked": true}))
    }

    /// `SET_SETTING` — §3.5 range + cross-validation. `quiet_mode` routes
    /// through the full §5.5 side effects and also emits
    /// `QUIET_MODE_CHANGED` (a settings-key write and the dedicated intent
    /// must be indistinguishable to surfaces).
    fn set_setting(&mut self, p: SettingPayload) -> EngineResult<Value> {
        let is_quiet = p.key == "quiet_mode";
        let updated = self.settings.set_key(&p.key, p.value.clone())?;
        self.settings = updated;
        self.store.save_setting(&p.key, &p.value)?;
        if is_quiet {
            let enabled = serde_json::from_value::<bool>(p.value.clone())
                .map_err(|e| invalid_payload(format!("quiet_mode: {e}")))?;
            self.apply_quiet_mode(enabled)?;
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
}

/// Lineage resolution kinds (§6.10).
pub(crate) enum LineageKind {
    Complete,
    Supersede,
    Revert,
}
