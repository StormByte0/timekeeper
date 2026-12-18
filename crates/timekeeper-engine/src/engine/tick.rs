//! Time-driven state machine — TK-DESIGN-001 §4.2, §5, §8, §2.4.
//!
//! `Engine::tick(observed_idle)` is called by the shell/CLI roughly once per
//! second (well under the §8.1 ≤ 5 s idle polling bound). Each pass:
//!
//! 1. re-opens an expired triage deferral (`TRIAGE_REOPENED`, §6.8);
//! 2. detects OS suspend via the `boottime − uptime` divergence (§2.4) and
//!    routes it through the §4.2 suspend rows;
//! 3. runs the recurring-check due check (§3.6);
//! 4. advances the block state machine for the current state.
//!
//! Key semantics implemented here (with the tests that pin them):
//!
//! * periodic heartbeat persists are **suppressed while an idle onset is
//!   detected** — required for the §3.2 rollback formula
//!   `min(idle_delta, heartbeat_delta)` to roll back the full pre-threshold
//!   span (T50: `420 − 300 = 120`), and for the back-dated re-idle edge to
//!   clamp to ~0 (T56). The spec never states this suppression; it is
//!   inferred from its own tests. See DEVIATIONS.md.
//! * the return prompt is composed on first return (`IDLE_RETURN_PROMPTED`)
//!   after evaluating `idle_span` *before* composing (§4.2), auto-pausing
//!   first when `span > idle_autopause` (T36);
//! * presence accumulates only while observed idle < 5 s (debounce), pauses
//!   during brief pauses `< idle_threshold` without disposing (T55), and
//!   triggers auto-`CLAIM_IDLE` / auto-`KEEP_PAUSED` at the
//!   `return_prompt_timeout_seconds` boundary (T41, T46);
//! * re-idle (`observed_idle ≥ idle_threshold`) or OS suspend while the
//!   prompt is pending auto-disposes immediately with the accumulated
//!   presence, and the claim branch back-dates a fresh idle onset
//!   (ADR-031, T49, T56).

use super::{Engine, HbCase, IDLE_DEBOUNCE_SECONDS, PING_RESPONSE_TIMEOUT_SECONDS};
use crate::error::*;
use crate::model::*;
use serde_json::json;

/// What triggered an automatic disposition of a pending return prompt.
#[derive(Debug, Clone, Copy)]
pub(crate) enum DisposeTrigger {
    /// `presence_accumulator ≥ return_prompt_timeout_seconds` (§4.2).
    Timeout,
    /// `observed_idle ≥ idle_threshold` while prompt pending (ADR-031);
    /// carries the observed idle seconds for the back-dated fresh onset.
    ReIdle(u64),
    /// OS suspend detected while prompt pending (§4.2 PENDING_REENTRY
    /// suspend row: auto-dispose first, then route the suspend).
    Suspend,
}

impl Engine {
    /// One engine tick. `observed_idle` is the OS-level idle seconds
    /// (`None` when the platform cannot report idle — Wayland degraded
    /// mode, spec §0.4).
    pub fn tick(&mut self, observed_idle: Option<u64>) {
        if self.day.is_none() {
            return;
        }

        // -- §6.8 deferral window expiry ---------------------------------
        if let Some(day) = self.day.clone() {
            if let Some(deferred_at) = day.triage_deferred_at {
                let elapsed = self
                    .now_wall()
                    .signed_duration_since(deferred_at)
                    .num_seconds();
                if elapsed >= self.settings.triage_defer_reminder_seconds {
                    let mut d = day;
                    d.triage_deferred_at = None;
                    let res = self.run_tx(true, |eng| {
                        eng.persist_day(&d)?;
                        eng.emit(
                            ev::TRIAGE_REOPENED,
                            Some(&d.id),
                            json!({"trigger": "timer"}),
                        )
                    });
                    match res {
                        Ok(()) => self.day = Some(d),
                        Err(e) => self.report_error("triage_reopen", &e),
                    }
                }
            }
        }

        // -- §2.4 suspend divergence detection ---------------------------
        let divergence = self.now_boottime().saturating_sub(self.now_uptime() as i64);
        let delta = divergence.saturating_sub(self.suspend_baseline as i64);
        if delta >= 1 {
            self.handle_suspend(delta as u64, observed_idle);
            self.suspend_baseline = divergence as u64;
            return; // one state transition per tick keeps event order sane
        }

        // -- block state machine (v2: runs BEFORE the alert/routine sweeps
        //    so a ping cleared this tick releases held alerts this tick,
        //    ≤ 1 s reaction — R9 note 7) -------------------------------
        if let Some(b) = self.block.clone() {
            match b.state {
                BlockState::Active => self.tick_active(b, observed_idle),
                BlockState::PendingReentry => self.tick_pending_reentry(b, observed_idle),
                BlockState::Paused => self.tick_paused(b, observed_idle),
                BlockState::Pending => {}
                other => {
                    let e = internal(format!("terminal state {other:?} occupies the slot"));
                    self.report_error("tick", &e);
                }
            }
        }

        // -- v2 §1.3 approaching-window cues ------------------------------
        self.tick_routine_windows();

        // -- v2 §2.2 periodic alerts (replaces the v1 §3.6 recurring check;
        //    the migrated legacy row still logs RECURRING_CHECK_DUE, R1) --
        self.tick_alerts();
    }

    // =====================================================================
    // ACTIVE
    // =====================================================================

    fn tick_active(&mut self, _b: Block, obs: Option<u64>) {
        // (1) Idle onset / sub-threshold return (§8.3).
        if let Some(oi) = obs {
            if oi >= IDLE_DEBOUNCE_SECONDS {
                if self.idle_boottime_anchor.is_none() {
                    // Debounced idle onset: set the atomic quadruple,
                    // back-dated to the last input. Idle-onset writes are
                    // NORMAL durability (§11). No event, no heartbeat.
                    let res = self.run_tx(false, |eng| {
                        let mut b = eng.require_slot_block()?;
                        eng.set_idle_onset(&mut b, oi);
                        eng.persist_block(&b)?;
                        eng.block = Some(b);
                        Ok(())
                    });
                    if let Err(e) = res {
                        self.report_error("idle_onset", &e);
                    }
                }
            } else if self.idle_boottime_anchor.is_some() {
                // §8.3: sub-threshold return clears ALL anchors so a later
                // OS suspend cannot roll back genuine work (T37).
                let res = self.run_tx(false, |eng| {
                    let mut b = eng.require_slot_block()?;
                    eng.clear_idle_anchors(&mut b);
                    eng.persist_block(&b)?;
                    eng.block = Some(b);
                    Ok(())
                });
                if let Err(e) = res {
                    self.report_error("idle_anchor_clear", &e);
                }
            }
        }

        // (2) Periodic heartbeat — §3.2, SUPPRESSED while an idle onset is
        // detected (see module docs / DEVIATIONS.md).
        let idle_active = self.idle_boottime_anchor.is_some();
        if !idle_active {
            if let Some(anchor) = self.hb_uptime_anchor {
                let since = self.now_uptime().saturating_sub(anchor);
                if since >= self.settings.heartbeat_interval_seconds as u64 {
                    let res = self.run_tx(false, |eng| {
                        let mut b = eng.require_slot_block()?;
                        if b.state == BlockState::Active {
                            eng.stamp_heartbeat(&mut b, HbCase::Live);
                            eng.persist_block(&b)?;
                            eng.block = Some(b);
                        }
                        Ok(())
                    });
                    if let Err(e) = res {
                        self.report_error("heartbeat", &e);
                    }
                }
            }
        }

        // (3) Overtime upward crossing (§4.2, once per crossing — T4, T35).
        // v2 §2.1: untimed blocks (planned_seconds = null) NEVER emit
        // OVERTIME_STARTED.
        let b = match self.block.clone() {
            Some(b) if b.state == BlockState::Active => b,
            _ => return,
        };
        if let Some(planned) = b.planned_seconds {
            if !b.overtime_started && self.elapsed_live() > planned {
                let res = self.run_tx(true, |eng| {
                    let mut b = eng.require_slot_block()?;
                    if b.state == BlockState::Active
                        && !b.overtime_started
                        && b.planned_seconds.is_some_and(|p| eng.elapsed_live() > p)
                    {
                        b.overtime_started = true;
                        eng.persist_block(&b)?;
                        eng.block = Some(b.clone());
                        eng.emit(
                            ev::OVERTIME_STARTED,
                            Some(&b.id),
                            json!({"elapsed_live": eng.elapsed_live(),
                                   "planned_seconds": b.planned_seconds}),
                        )?;
                    }
                    Ok(())
                });
                if let Err(e) = res {
                    self.report_error("overtime", &e);
                }
            }
        }

        // (4) Idle threshold crossing → PENDING_REENTRY (§4.2, T1/T50).
        if let Some(anchor) = self.idle_boottime_anchor {
            let span = self.now_boottime() - anchor;
            if span >= self.settings.idle_threshold {
                self.transition_idle_detected(span);
                return; // state changed; ping logic suppressed by state
            }
        }

        // (5) Ping lifecycle (§5) — ACTIVE only; suppressed in quiet mode.
        if self.settings.quiet_mode {
            return;
        }
        let Some(b) = self.block.clone() else { return };
        if b.state != BlockState::Active {
            return;
        }
        if b.ping_outstanding {
            // Response timeout → re-emit (≤ 2) → auto-snooze (§4.2).
            if let Some(deadline) = self.ping_response_deadline {
                if self.now_boottime() >= deadline {
                    if b.ping_attempts < 2 {
                        let res = self.run_tx(true, |eng| {
                            let mut b = eng.require_slot_block()?;
                            b.ping_attempts += 1;
                            let deadline = eng.now_boottime() + PING_RESPONSE_TIMEOUT_SECONDS;
                            eng.ping_response_deadline = Some(deadline);
                            eng.persist_block(&b)?;
                            eng.block = Some(b.clone());
                            eng.emit(
                                ev::PING_REEMITTED,
                                Some(&b.id),
                                json!({"attempt": b.ping_attempts}),
                            )
                        });
                        if let Err(e) = res {
                            self.report_error("ping_reemit", &e);
                        }
                    } else {
                        let res = self.run_tx(true, |eng| {
                            let mut b = eng.require_slot_block()?;
                            b.ping_outstanding = false;
                            b.ping_emitted_at = None;
                            eng.ping_response_deadline = None;
                            let snooze = eng.settings.default_snooze_seconds;
                            eng.set_ping_deadline(&mut b, snooze)?;
                            eng.persist_block(&b)?;
                            eng.block = Some(b.clone());
                            eng.emit(
                                ev::PING_RESPONDED,
                                Some(&b.id),
                                json!({"disposition": "auto_snooze", "auto": true}),
                            )
                        });
                        if let Err(e) = res {
                            self.report_error("ping_timeout", &e);
                        }
                    }
                }
            }
        } else if let Some(np) = self.next_ping_mono {
            if self.now_boottime() >= np {
                // Ping due (§5.5 suppression conditions all false here).
                let res = self.run_tx(true, |eng| {
                    let mut b = eng.require_slot_block()?;
                    if b.state == BlockState::Active && !b.ping_outstanding {
                        b.ping_outstanding = true;
                        b.ping_emitted_at = Some(eng.now_wall());
                        b.ping_attempts = 0;
                        let deadline = eng.now_boottime() + PING_RESPONSE_TIMEOUT_SECONDS;
                        eng.ping_response_deadline = Some(deadline);
                        eng.persist_block(&b)?;
                        eng.block = Some(b.clone());
                        eng.emit(
                            ev::PING_EMITTED,
                            Some(&b.id),
                            json!({"title": b.title,
                                   "elapsed_live": eng.elapsed_live(),
                                   "remaining_seconds": b.remaining_seconds(eng.elapsed_live()),
                                   "overtime": b.overtime_started}),
                        )
                    } else {
                        Ok(())
                    }
                });
                if let Err(e) = res {
                    self.report_error("ping_emit", &e);
                }
            } else {
                // Pre-warning (§5.1): fires once per scheduled deadline, at
                // `np − prewarn`; never late (the token is pre-stamped at
                // scheduling when the prewarn point is already past — T31,
                // §4.3 short-grace/SNOOZE case) and never twice.
                let prewarn = b.prewarn_seconds;
                if prewarn > 0
                    && np - prewarn <= self.now_boottime()
                    && b.prewarn_emitted_for_ping_boottime != Some(np)
                {
                    let res = self.run_tx(true, |eng| {
                        let mut b = eng.require_slot_block()?;
                        let due = b.state == BlockState::Active
                            && !b.ping_outstanding
                            && b.prewarn_seconds > 0
                            && b.prewarn_emitted_for_ping_boottime != eng.next_ping_mono;
                        if due {
                            if let Some(np) = eng.next_ping_mono {
                                if np - b.prewarn_seconds <= eng.now_boottime() {
                                    b.prewarn_emitted_for_ping_boottime = Some(np);
                                    eng.persist_block(&b)?;
                                    eng.block = Some(b.clone());
                                    eng.emit(
                                        ev::PREWARN_EMITTED,
                                        Some(&b.id),
                                        json!({"in_seconds": np - eng.now_boottime()}),
                                    )?;
                                }
                            }
                        }
                        Ok(())
                    });
                    if let Err(e) = res {
                        self.report_error("prewarn", &e);
                    }
                }
            }
        }
    }

    /// §4.2 `ACTIVE --idle ≥ threshold--> PENDING_REENTRY`: roll back the
    /// pre-threshold idle from `elapsed_live`, stamp the rollback heartbeat
    /// (case 3), retain the ping deadline, clear an outstanding ping with
    /// `PING_RESPONDED(disposition=idle)`.
    fn transition_idle_detected(&mut self, span: i64) {
        let res = self.run_tx(true, |eng| {
            let mut b = eng.require_slot_block()?;
            let now_uptime = eng.now_uptime();
            // §3.2: rollback = min(idle_delta_uptime, heartbeat_delta_uptime)
            // clamped ≥ 0 and to accrued time (back-dated re-idle edge, T56).
            let idle_delta =
                now_uptime.saturating_sub(eng.idle_uptime_anchor.unwrap_or(now_uptime));
            let hb_delta = now_uptime.saturating_sub(eng.hb_uptime_anchor.unwrap_or(now_uptime));
            let rollback = idle_delta.min(hb_delta) as i64;
            let live = eng.elapsed_live();
            b.elapsed_seconds = (live - rollback).max(0);
            if b.planned_seconds.is_some_and(|p| b.elapsed_seconds < p) {
                b.overtime_started = false; // T35: latch resets below planned
            }
            eng.stamp_heartbeat(&mut b, HbCase::Fixed);
            if b.ping_outstanding {
                eng.emit(
                    ev::PING_RESPONDED,
                    Some(&b.id),
                    json!({"disposition": "idle", "auto": true}),
                )?;
                b.ping_outstanding = false;
                eng.ping_response_deadline = None;
            }
            b.state = BlockState::PendingReentry;
            b.pending_idle_span_seconds = None; // no return yet
                                                // next_ping triple retained (§4.2) — pings suppressed by state.
            eng.persist_block(&b)?;
            eng.block = Some(b.clone());
            eng.emit(
                ev::IDLE_DETECTED,
                Some(&b.id),
                json!({"reason": "idle_threshold", "span_seconds": span,
                       "rolled_back_seconds": rollback}),
            )
        });
        if let Err(e) = res {
            self.report_error("idle_detected", &e);
        }
    }

    // =====================================================================
    // PENDING_REENTRY
    // =====================================================================

    fn tick_pending_reentry(&mut self, _b: Block, obs: Option<u64>) {
        // §11: immediate presence check on startup recovery (T42).
        if self.startup_presence_check {
            self.startup_presence_check = false;
            if let Some(oi) = obs {
                if oi < IDLE_DEBOUNCE_SECONDS {
                    self.compose_return_prompt(true);
                    return;
                }
            }
        }

        let b = match self.block.clone() {
            Some(b) if b.state == BlockState::PendingReentry => b,
            _ => return,
        };

        // Absence autopause (§4.2): evaluated from the boottime anchor,
        // INDEPENDENT of `observed_idle` — OS idle counters may freeze
        // during suspend while the anchor keeps counting (§13.2).
        if b.pending_idle_span_seconds.is_none() {
            if let Some(anchor) = self.idle_boottime_anchor {
                if self.now_boottime() - anchor >= self.settings.idle_autopause {
                    self.autopause_from_reentry();
                    return;
                }
            }
        }

        let Some(oi) = obs else { return };

        if oi >= self.settings.idle_threshold as u64 {
            // Re-idle while a prompt is pending → immediate auto-dispose
            // (ADR-031). Absence without a prompt is handled above.
            if b.pending_idle_span_seconds.is_some() {
                self.auto_dispose_prompt(DisposeTrigger::ReIdle(oi));
            }
            return;
        }

        if oi < IDLE_DEBOUNCE_SECONDS {
            if b.pending_idle_span_seconds.is_none() {
                // First return since IDLE_DETECTED → compose the prompt.
                self.compose_return_prompt(false);
            } else {
                // Presence segment (ADR-031): accumulate uptime seconds while
                // observed idle < debounce.
                let acc = self.accumulate_presence();
                if acc >= self.settings.return_prompt_timeout_seconds as u64 {
                    self.auto_dispose_prompt(DisposeTrigger::Timeout);
                }
            }
            return;
        }

        // debounce ≤ observed < threshold: brief pause — presence pauses
        // WITHOUT auto-disposing (T55).
        self.presence_anchor = None;
    }

    // =====================================================================
    // PAUSED
    // =====================================================================

    fn tick_paused(&mut self, _b: Block, obs: Option<u64>) {
        let b = match self.block.clone() {
            Some(b) if b.state == BlockState::Paused => b,
            _ => return,
        };
        if !b.auto_paused {
            return; // manual pause: nothing time-driven (ping frozen)
        }

        // §11 startup presence check for auto-paused recovery (T42).
        if self.startup_presence_check {
            self.startup_presence_check = false;
            if let Some(oi) = obs {
                if oi < IDLE_DEBOUNCE_SECONDS {
                    self.compose_return_prompt(true);
                    return;
                }
            }
        }

        let Some(oi) = obs else { return };
        if oi >= self.settings.idle_threshold as u64 {
            // §4.2 PAUSED(auto) re-idle row: immediate auto-disposition.
            if b.pending_idle_span_seconds.is_some() {
                self.auto_dispose_paused(DisposeTrigger::ReIdle(oi));
            }
            return;
        }
        if oi < IDLE_DEBOUNCE_SECONDS {
            if b.pending_idle_span_seconds.is_none() {
                // First return since AUTO_PAUSED → prompt WITHOUT the claim
                // offer (§8.3: past idle_autopause is not claimable).
                self.compose_return_prompt(false);
            } else {
                let acc = self.accumulate_presence();
                if acc >= self.settings.return_prompt_timeout_seconds as u64 {
                    self.auto_dispose_paused(DisposeTrigger::Timeout);
                }
            }
            return;
        }
        self.presence_anchor = None;
    }

    // =====================================================================
    // Shared pieces
    // =====================================================================

    /// Accumulate one presence segment; returns the total so far.
    fn accumulate_presence(&mut self) -> u64 {
        let now_uptime = self.now_uptime();
        if let Some(anchor) = self.presence_anchor {
            self.presence = self
                .presence
                .saturating_add(now_uptime.saturating_sub(anchor));
        }
        self.presence_anchor = Some(now_uptime);
        self.presence
    }

    /// §4.2 "input returns" row: evaluate `span` **before** composing the
    /// prompt; auto-pause first when `span > idle_autopause`; freeze anchors,
    /// record `pending_idle_span_seconds`, initialize presence.
    ///
    /// `re_present` = startup-recovery path (§11): re-present a preserved
    /// (already recorded) span instead of recomputing it (T52/T54).
    fn compose_return_prompt(&mut self, re_present: bool) {
        let Some(mut b) = self.block.clone() else {
            return;
        };

        if b.state == BlockState::PendingReentry && !re_present {
            let span = self
                .idle_boottime_anchor
                .map(|a| (self.now_boottime() - a).max(0))
                .unwrap_or(0);
            if span > self.settings.idle_autopause {
                // Autopause BEFORE composing (§4.2; T36 second half).
                self.autopause_from_reentry();
                b = match self.block.clone() {
                    Some(b) => b,
                    None => return,
                };
            }
        }

        let span: i64 = if let Some(recorded) = b.pending_idle_span_seconds.filter(|_| re_present) {
            recorded
        } else if b.state == BlockState::Paused && b.auto_paused {
            // §4.2 PAUSED(auto) return row: span from the retained anchor.
            self.idle_boottime_anchor
                .map(|a| (self.now_boottime() - a).max(0))
                .unwrap_or(0)
        } else {
            self.idle_boottime_anchor
                .map(|a| (self.now_boottime() - a).max(0))
                .unwrap_or(0)
        };
        let claimable =
            b.state == BlockState::PendingReentry && span <= self.settings.idle_autopause;

        let res = self.run_tx(true, |eng| {
            b.pending_idle_span_seconds = Some(span);
            eng.presence = 0;
            eng.presence_anchor = Some(eng.now_uptime());
            eng.persist_block(&b)?;
            eng.block = Some(b.clone());
            eng.emit(
                ev::IDLE_RETURN_PROMPTED,
                Some(&b.id),
                json!({"span_seconds": span, "claimable": claimable,
                       "state": b.state.as_str()}),
            )?;
            eng.emit_surface(
                "RETURN_PROMPT_REQUIRED",
                json!({"span_seconds": span, "claimable": claimable,
                       "offer_claim": claimable,
                       "offer_postpone": true}),
            );
            Ok(())
        });
        if let Err(e) = res {
            self.report_error("return_prompt", &e);
        }
    }

    /// §4.2 `PENDING_REENTRY --idle ≥ autopause--> PAUSED(auto)`:
    /// freeze `remaining_ping_seconds` against the idle ONSET anchor, clear
    /// the ping-deadline triple, retain idle anchors for the return prompt.
    fn autopause_from_reentry(&mut self) {
        let res = self.run_tx(true, |eng| {
            let mut b = eng.require_slot_block()?;
            if b.state != BlockState::PendingReentry {
                return Ok(());
            }
            b.remaining_ping_seconds = match (eng.next_ping_mono, eng.idle_boottime_anchor) {
                (Some(np), Some(anchor)) => Some((np - anchor).max(0)),
                (Some(np), None) => Some((np - eng.now_boottime()).max(0)),
                (None, _) => Some(0),
            };
            eng.clear_ping_deadline(&mut b);
            b.auto_paused = true;
            b.state = BlockState::Paused;
            eng.persist_block(&b)?;
            eng.block = Some(b.clone());
            eng.emit(
                ev::AUTO_PAUSED,
                Some(&b.id),
                json!({"remaining_ping_seconds": b.remaining_ping_seconds}),
            )
        });
        if let Err(e) = res {
            self.report_error("autopause", &e);
        }
    }

    /// Automatic disposition of a pending return prompt on a block in
    /// `PENDING_REENTRY` (§4.2 timeout / re-idle / suspend rows):
    /// full auto-`CLAIM_IDLE` (span + presence credited, ping-deadline
    /// triple rescheduled per §4.3 — T53) when claimable, else
    /// auto-`KEEP_PAUSED` (`BLOCK_PAUSED(reason=auto_timeout)`).
    fn auto_dispose_prompt(&mut self, trigger: DisposeTrigger) {
        let claimable = {
            let Some(b) = self.block.clone() else { return };
            b.pending_idle_span_seconds.unwrap_or(i64::MAX) <= self.settings.idle_autopause
        };
        let res = self.run_tx(true, |eng| {
            let mut b = eng.require_slot_block()?;
            if b.pending_idle_span_seconds.is_none() {
                return Ok(());
            }
            let span = b.pending_idle_span_seconds.unwrap();
            if claimable {
                // Full manual-CLAIM_IDLE side effects (§4.2).
                let presence_credited = eng.presence;
                b.elapsed_seconds += span + presence_credited as i64;
                let rem = eng
                    .next_ping_mono
                    .map(|np| (np - eng.now_boottime()).max(0))
                    .unwrap_or(b.ping_interval_seconds);
                let delay = eng
                    .settings
                    .reentry_grace_seconds
                    .max(rem.min(b.ping_interval_seconds));
                b.pending_idle_span_seconds = None;
                eng.clear_idle_anchors(&mut b);
                eng.presence = 0;
                eng.presence_anchor = None;
                b.state = BlockState::Active;
                b.auto_paused = false;
                eng.set_ping_deadline(&mut b, delay)?;
                eng.stamp_heartbeat(&mut b, HbCase::Entry);
                eng.persist_block(&b)?;
                eng.block = Some(b.clone());
                eng.emit(
                    ev::RETURN_PROMPT_ANSWERED,
                    Some(&b.id),
                    json!({"action": "claim_idle", "auto": true,
                           "idle_span_seconds": span,
                           "presence_seconds": presence_credited}),
                )?;
                eng.emit(ev::BLOCK_RESUMED, Some(&b.id), json!({"via": "auto_claim"}))?;
            } else {
                // Auto-KEEP_PAUSED: freeze remaining against the onset anchor.
                b.remaining_ping_seconds = match (eng.next_ping_mono, eng.idle_boottime_anchor) {
                    (Some(np), Some(anchor)) => Some((np - anchor).max(0)),
                    (Some(np), None) => Some((np - eng.now_boottime()).max(0)),
                    (None, _) => Some(0),
                };
                eng.clear_ping_deadline(&mut b);
                b.pending_idle_span_seconds = None;
                eng.clear_idle_anchors(&mut b);
                eng.presence = 0;
                eng.presence_anchor = None;
                b.state = BlockState::Paused;
                b.auto_paused = false;
                eng.persist_block(&b)?;
                eng.block = Some(b.clone());
                eng.emit(
                    ev::RETURN_PROMPT_ANSWERED,
                    Some(&b.id),
                    json!({"action": "keep_paused", "auto": true}),
                )?;
                eng.emit(
                    ev::BLOCK_PAUSED,
                    Some(&b.id),
                    json!({"reason": "auto_timeout"}),
                )?;
            }
            Ok(())
        });
        if let Err(e) = res {
            self.report_error("auto_dispose", &e);
        }

        // ADR-031: re-idle auto-dispose starts a FRESH idle onset back-dated
        // to `now − observed_idle` so anchors never span two absences (T56).
        if claimable {
            if let DisposeTrigger::ReIdle(oi) = trigger {
                let res = self.run_tx(false, |eng| {
                    let mut b = eng.require_slot_block()?;
                    if b.state == BlockState::Active {
                        eng.set_idle_onset(&mut b, oi);
                        eng.persist_block(&b)?;
                        eng.block = Some(b);
                    }
                    Ok(())
                });
                if let Err(e) = res {
                    self.report_error("fresh_onset", &e);
                }
            }
        }
    }

    /// Automatic disposition for a pending prompt on an AUTO-PAUSED block
    /// (§4.2 PAUSED(auto) rows): no claim path exists; resolves to
    /// `BLOCK_PAUSED(reason=auto_timeout)` with `auto_paused` cleared.
    fn auto_dispose_paused(&mut self, _trigger: DisposeTrigger) {
        let res = self.run_tx(true, |eng| {
            let mut b = eng.require_slot_block()?;
            if b.state != BlockState::Paused
                || !b.auto_paused
                || b.pending_idle_span_seconds.is_none()
            {
                return Ok(());
            }
            b.auto_paused = false;
            b.pending_idle_span_seconds = None;
            eng.clear_idle_anchors(&mut b);
            eng.presence = 0;
            eng.presence_anchor = None;
            eng.persist_block(&b)?;
            eng.block = Some(b.clone());
            eng.emit(
                ev::RETURN_PROMPT_ANSWERED,
                Some(&b.id),
                json!({"action": "keep_paused", "auto": true}),
            )?;
            eng.emit(
                ev::BLOCK_PAUSED,
                Some(&b.id),
                json!({"reason": "auto_timeout"}),
            )
        });
        if let Err(e) = res {
            self.report_error("auto_dispose_paused", &e);
        }
    }

    // =====================================================================
    // OS suspend routing (§4.2 suspend rows, §13.2)
    // =====================================================================

    /// An OS suspend of `delta` seconds elapsed since the last tick (the
    /// process was frozen). Route through the §4.2 rows:
    ///
    /// * ACTIVE → PENDING_REENTRY (rollback if a live idle period was
    ///   running, else a fresh absence anchored at suspend start);
    /// * PENDING_REENTRY with a pending prompt → auto-dispose first, then
    ///   route the suspend through the resulting state;
    /// * PENDING_REENTRY without a prompt → idle extends across suspend
    ///   (anchors retained);
    /// * PAUSED → no-op.
    fn handle_suspend(&mut self, delta: u64, _obs: Option<u64>) {
        // §4.2 PENDING_REENTRY suspend row: auto-dispose pending prompts
        // BEFORE routing (T49: credit span + presence first).
        let had_prompt = matches!(
            self.block.as_ref(),
            Some(b) if b.state == BlockState::PendingReentry && b.pending_idle_span_seconds.is_some()
        );
        if had_prompt {
            self.auto_dispose_prompt(DisposeTrigger::Suspend);
        }

        let state = self.block.as_ref().map(|b| b.state);
        match state {
            Some(BlockState::Active) => {
                let res = self.run_tx(true, |eng| {
                    let mut b = eng.require_slot_block()?;
                    let now_uptime = eng.now_uptime();
                    let now_boottime = eng.now_boottime();
                    let now_wall = eng.now_wall();
                    if let Some(idle_anchor) = eng.idle_uptime_anchor {
                        // Live idle period running: roll back the
                        // pre-threshold idle span (§4.2 suspend row).
                        let idle_delta = now_uptime.saturating_sub(idle_anchor);
                        let hb_delta =
                            now_uptime.saturating_sub(eng.hb_uptime_anchor.unwrap_or(now_uptime));
                        let rollback = idle_delta.min(hb_delta) as i64;
                        let live = eng.elapsed_live();
                        b.elapsed_seconds = (live - rollback).max(0);
                        if b.planned_seconds.is_some_and(|p| b.elapsed_seconds < p) {
                            b.overtime_started = false;
                        }
                    } else {
                        // Fresh absence: anchors at suspend start. Uptime was
                        // frozen during suspend, so the uptime anchor is
                        // `now` (not back-dated by delta); boottime/wall are.
                        b.idle_since = Some(now_wall - chrono::Duration::seconds(delta as i64));
                        b.idle_since_boottime = Some(now_boottime - delta as i64);
                        eng.idle_boottime_anchor = Some(now_boottime - delta as i64);
                        eng.idle_uptime_anchor = Some(now_uptime);
                        b.elapsed_seconds = eng.elapsed_live();
                    }
                    eng.stamp_heartbeat(&mut b, HbCase::Fixed);
                    if b.ping_outstanding {
                        eng.emit(
                            ev::PING_RESPONDED,
                            Some(&b.id),
                            json!({"disposition": "suspend", "auto": true}),
                        )?;
                        b.ping_outstanding = false;
                        eng.ping_response_deadline = None;
                    }
                    b.state = BlockState::PendingReentry;
                    b.pending_idle_span_seconds = None;
                    eng.persist_block(&b)?;
                    eng.block = Some(b.clone());
                    eng.emit(
                        ev::SYSTEM_SUSPENDED,
                        Some(&b.id),
                        json!({"delta_seconds": delta}),
                    )?;
                    eng.emit(
                        ev::SYSTEM_RESUMED,
                        Some(&b.id),
                        json!({"delta_seconds": delta}),
                    )?;
                    eng.emit(
                        ev::IDLE_DETECTED,
                        Some(&b.id),
                        json!({"reason": "os_suspend", "delta_seconds": delta}),
                    )
                });
                if let Err(e) = res {
                    self.report_error("suspend_active", &e);
                }
            }
            Some(BlockState::PendingReentry) => {
                // Idle extends across suspend (boottime anchors keep
                // counting); pings remain suppressed; no immediate ping on
                // lid-open (T30) — the retained deadline is handled by the
                // claim/keep rescheduling rules (§4.3).
                let res = self.run_tx(true, |eng| {
                    let b = eng.require_slot_block()?;
                    eng.emit(
                        ev::SYSTEM_SUSPENDED,
                        Some(&b.id),
                        json!({"delta_seconds": delta}),
                    )?;
                    eng.emit(
                        ev::SYSTEM_RESUMED,
                        Some(&b.id),
                        json!({"delta_seconds": delta}),
                    )
                });
                if let Err(e) = res {
                    self.report_error("suspend_reentry", &e);
                }
            }
            Some(other) => {
                // PAUSED: no-op. PENDING: nothing scheduled.
                let res = self.run_tx(true, |eng| {
                    let b = eng.require_slot_block()?;
                    eng.emit(
                        ev::SYSTEM_SUSPENDED,
                        Some(&b.id),
                        json!({"delta_seconds": delta, "state": other.as_str()}),
                    )?;
                    eng.emit(
                        ev::SYSTEM_RESUMED,
                        Some(&b.id),
                        json!({"delta_seconds": delta}),
                    )
                });
                if let Err(e) = res {
                    self.report_error("suspend_other", &e);
                }
            }
            None => {}
        }
    }

    // =====================================================================
    // v2 §2.2 — periodic alerts (replaces the v1 §3.6 recurring check)
    // =====================================================================

    /// `HH:MM` window check (§2.2): active when both bounds are set;
    /// `start > end` wraps across midnight.
    fn alert_in_active_window(a: &PeriodicAlert, minutes_of_day: i64) -> bool {
        let start = a.active_start_local.as_deref().and_then(Self::parse_hhmm);
        let end = a.active_end_local.as_deref().and_then(Self::parse_hhmm);
        match (start, end) {
            (Some(s), Some(e)) => {
                if s <= e {
                    minutes_of_day >= s && minutes_of_day < e
                } else {
                    // Cross-midnight window (e.g. 22:00–06:00).
                    minutes_of_day >= s || minutes_of_day < e
                }
            }
            _ => true, // No window (or only one bound): always active.
        }
    }

    /// §2.2 due sweep: fires at most one notice per alert
    /// (`pending_since` suppresses re-emission), holds while a block ping
    /// is outstanding, respects quiet mode and active windows. Runs AFTER
    /// the block state machine (R9 note 7).
    fn tick_alerts(&mut self) {
        if self.settings.quiet_mode || self.day.is_none() {
            return;
        }
        // §2.2: never collides with an outstanding block ping — the ping
        // holds ALERT_DUE until it clears.
        if let Some(b) = &self.block {
            if b.state == BlockState::Active && b.ping_outstanding {
                return;
            }
        }
        let now = self.now_wall();
        let minutes = self.local_minutes_of_day(now);
        let due: Vec<usize> = self
            .alerts
            .iter()
            .enumerate()
            .filter(|(_, a)| {
                a.enabled
                    && a.pending_since.is_none()
                    && a.next_due_at.is_some_and(|d| d <= now)
            })
            .filter(|(_, a)| Self::alert_in_active_window(a, minutes))
            .map(|(i, _)| i)
            .collect();
        if due.is_empty() {
            return;
        }
        let res = self.run_tx(true, |eng| {
            let now = eng.now_wall();
            for idx in due {
                let (label, id) = {
                    let a = &mut eng.alerts[idx];
                    a.pending_since = Some(now);
                    eng.store.update_periodic_alert(a)?;
                    (a.label.clone(), a.id.clone())
                };
                // R1: the migrated v1 recurring-check row keeps logging the
                // v1 token so the deprecated shims and v1 surfaces behave
                // identically.
                if Some(&id) == eng.legacy_alert_id.as_ref() {
                    eng.emit(ev::RECURRING_CHECK_DUE, None, json!({"label": label}))?;
                } else {
                    eng.emit(ev::ALERT_DUE, Some(&id), json!({"label": label}))?;
                }
            }
            Ok(())
        });
        if let Err(e) = res {
            self.report_error("alert_due", &e);
        }
    }

    // =====================================================================
    // v2 §1.3 — approaching-window cue
    // =====================================================================

    /// One passive, non-focus-stealing `ROUTINE_WINDOW_APPROACHING` notice
    /// per UPCOMING instance when `now` enters
    /// `[target − window_remind_minutes, target]`. Suppressed in quiet mode;
    /// a CLOCK routine whose window already passed at WAKE simply never
    /// enters the window (no cue, silent skip at SLEEP — R9 note 3).
    fn tick_routine_windows(&mut self) {
        if self.settings.quiet_mode {
            return;
        }
        let Some(day) = self.day.clone() else {
            return;
        };
        let now = self.now_wall();
        let instances = match self.store.routine_instances_for_day(&day.id) {
            Ok(l) => l,
            Err(_) => return,
        };
        let due: Vec<RoutineInstance> = instances
            .into_iter()
            .filter(|i| {
                i.state == InstanceState::Upcoming
                    && i.window_notified_at.is_none()
                    && i
                        .window_remind_minutes
                        .is_some_and(|m| m > 0)
                    && i
                        .target_start_at
                        .is_some_and(|t| {
                            now >= t - chrono::Duration::minutes(i.window_remind_minutes.unwrap())
                                && now <= t
                        })
            })
            .collect();
        if due.is_empty() {
            return;
        }
        let res = self.run_tx(true, |eng| {
            let now = eng.now_wall();
            for mut inst in due {
                inst.window_notified_at = Some(now);
                eng.store.update_routine_instance(&inst)?;
                eng.emit(
                    ev::ROUTINE_WINDOW_APPROACHING,
                    Some(&inst.id),
                    json!({"title": inst.title, "target_start_at": inst.target_start_at,
                           "remind_minutes": inst.window_remind_minutes}),
                )?;
            }
            Ok(())
        });
        if let Err(e) = res {
            self.report_error("routine_window", &e);
        }
    }
}
