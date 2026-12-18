//! The Engine — TK-DESIGN-001 §2, §3, §4, §11.
//!
//! The engine is the **sole writer** (ADR-004): every state mutation flows
//! through a versioned, idempotent intent (§10.1) or through the internal
//! tick loop (time-based transitions: pings, idle thresholds, suspends,
//! triage reopen, recurring checks). All writes go through short SQLite
//! transactions; events are appended atomically with the state they describe.
//!
//! Module layout:
//! * `mod.rs` — struct, startup recovery (§11), dispatch envelope, snapshot.
//! * `intents.rs` — every §10.1 intent handler.
//! * `tick.rs` — the time-driven state machine (§4.2, §5, §8).

mod intents;
mod tick;

use crate::api::*;
use crate::clocks::Clocks;
use crate::error::*;
use crate::model::*;
use crate::settings::Settings;
use crate::store::Store;
use chrono::{Datelike, DateTime, Utc};
use std::sync::Arc;

/// §5.5 ping emission is suppressed while a ping is outstanding (§13.1).
pub const PING_RESPONSE_TIMEOUT_SECONDS: i64 = 300;
/// §8.2 normative constant: `observed_idle < 5s` counts as present.
pub const IDLE_DEBOUNCE_SECONDS: u64 = 5;
/// Intent dedup window floor (§10: "at least 60 seconds"). We keep 1 h and
/// prune older rows (§11).
const DEDUP_WINDOW_SECONDS: i64 = 3_600;

/// Heartbeat stamp cases (§3.2 three-step atomic write, §1.5.2):
/// * `Entry` — on every transition into `ACTIVE` (`live = elapsed_seconds`);
/// * `Live` — periodic ticks and graceful `QUIT` (`live = elapsed_live`);
/// * `Fixed` — rollback/exit stamps (`live = elapsed_seconds`, already
///   corrected — never re-derived from the pre-rollback anchor).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HbCase {
    Entry,
    Live,
    Fixed,
}

/// The engine. Owns the store connection, the live slot block, and the
/// in-memory quantities listed in §3.7.
pub struct Engine {
    pub(crate) store: Store,
    pub(crate) clocks: Arc<dyn Clocks>,
    pub(crate) settings: Settings,

    /// The at-most-one OPEN day (§3.1).
    pub(crate) day: Option<Day>,
    /// The single non-terminal block (§3.2), cached in memory and written
    /// through on every mutation.
    pub(crate) block: Option<Block>,

    // -- In-memory quantities (§3.7) ---------------------------------------
    /// `heartbeat_uptime_mono` — uptime anchor for live elapsed derivation.
    pub(crate) hb_uptime_anchor: Option<u64>,
    /// `idle_since_uptime_mono` — uptime anchor of the current idle onset.
    pub(crate) idle_uptime_anchor: Option<u64>,
    /// `idle_since_mono` — boottime anchor (mirrors persisted
    /// `idle_since_boottime`).
    pub(crate) idle_boottime_anchor: Option<i64>,
    /// `next_ping_mono` — authoritative ping deadline (mirrors persisted
    /// `next_ping_boottime`).
    pub(crate) next_ping_mono: Option<i64>,
    /// `presence_accumulator` — uptime seconds accrued during a pending
    /// return prompt while observed idle < debounce (ADR-031). In-memory
    /// only: lost on crash by design (§14.2 bounds this).
    pub(crate) presence: u64,
    /// Uptime anchor for the current presence segment.
    pub(crate) presence_anchor: Option<u64>,
    /// Boottime deadline of the outstanding ping's response timeout.
    pub(crate) ping_response_deadline: Option<i64>,
    /// `boottime − uptime` at the last tick; suspend detection watches this
    /// divergence (§2.4, §13.2). See DEVIATIONS.md for the divergence method.
    pub(crate) suspend_baseline: u64,

    // -- Runtime state --------------------------------------------------------
    /// §11: run the immediate presence check on the first tick after
    /// recovery into `PENDING_REENTRY` or `PAUSED(auto_paused)` (T42).
    pub(crate) startup_presence_check: bool,
    /// v2 §2.2: all periodic alerts, cached in memory (sole writer ⇒ safe).
    pub(crate) alerts: Vec<PeriodicAlert>,
    /// v2 R1: id of the migrated v1 recurring-check row — the deprecated
    /// `SET_RECURRING_CHECK`/`ACK_RECURRING_CHECK` shims operate on it.
    pub(crate) legacy_alert_id: Option<String>,

    /// Engine → surface push queue (§10.2). Drained by the shell/CLI.
    outbox: Vec<SurfaceEvent>,
    dispatch_count: u64,
}

impl Engine {
    // =====================================================================
    // Construction + startup recovery (§11)
    // =====================================================================

    /// Open the engine over `store` with clock source `clocks`, running
    /// startup recovery. Emits recovery events (`IDLE_DETECTED(reason=
    /// recovery)`, `AUTO_PAUSED`, `TRIAGE_REOPENED` when applicable) into
    /// the outbox for surfaces.
    pub fn open(store: Store, clocks: Arc<dyn Clocks>) -> EngineResult<Engine> {
        let settings = store.load_settings()?;
        let alerts = store.periodic_alerts()?;
        let legacy_alert_id = store.meta_get("legacy_alert_id")?;
        let mut eng = Engine {
            store,
            clocks,
            settings,
            day: None,
            block: None,
            hb_uptime_anchor: None,
            idle_uptime_anchor: None,
            idle_boottime_anchor: None,
            next_ping_mono: None,
            presence: 0,
            presence_anchor: None,
            ping_response_deadline: None,
            suspend_baseline: 0,
            startup_presence_check: false,
            alerts,
            legacy_alert_id,
            outbox: Vec::new(),
            dispatch_count: 0,
        };
        // Suspend baseline BEFORE any other clock use.
        eng.suspend_baseline = eng
            .clocks
            .boottime_mono_now()
            .saturating_sub(eng.clocks.uptime_mono_now());
        eng.recover()?;
        Ok(eng)
    }

    fn recover(&mut self) -> EngineResult<()> {
        // Prune stale dedup rows on startup (§11).
        let now = self.now_wall();
        self.store
            .prune_dedup(&(now - chrono::Duration::seconds(DEDUP_WINDOW_SECONDS)))?;

        self.day = self.store.open_day()?;
        let Some(day) = self.day.clone() else {
            return Ok(());
        };

        // A deferral window that expired while we were down re-closes the
        // gate (§6.8) — emit TRIAGE_REOPENED if the reminder passed.
        if let Some(deferred_at) = day.triage_deferred_at {
            let elapsed = now.signed_duration_since(deferred_at).num_seconds();
            if elapsed >= self.settings.triage_defer_reminder_seconds {
                let mut d = day.clone();
                d.triage_deferred_at = None;
                self.run_tx(true, |eng| {
                    eng.persist_day(&d)?;
                    eng.emit(
                        ev::TRIAGE_REOPENED,
                        Some(&d.id),
                        serde_json::json!({"reason": "startup_recovery"}),
                    )
                })?;
                self.day = Some(d);
            }
        }

        let block = self.store.slot_block(&day.id)?;
        let Some(mut b) = block else {
            return Ok(());
        };

        // §3.2 invariant: ping_outstanding is false unless state == ACTIVE.
        // Recovery always leaves ACTIVE (§11), so the flag cannot survive.
        if b.ping_outstanding {
            b.ping_outstanding = false;
        }

        let now = self.now_wall();
        let boottime_now = self.clocks.boottime_mono_now() as i64;
        let uptime_now = self.clocks.uptime_mono_now();
        let current_boot_id = self.clocks.boot_id();

        // -- restore the authoritative ping deadline (§11) -----------------
        if b.next_ping_at.is_some() {
            let same_boot = b.last_heartbeat_boot_id.as_deref() == Some(current_boot_id.as_str())
                && b.next_ping_boottime.is_some();
            self.next_ping_mono =
                if same_boot && boottime_now >= b.last_heartbeat_boottime.unwrap_or(0) {
                    b.next_ping_boottime
                } else {
                    // OS reboot or missing anchor: wall fallback, clamped ≥ 0.
                    // next_ping_at is in the future ⇒ now − t < 0 ⇒ delay = t − now.
                    let wall_delta = b
                        .next_ping_at
                        .map(|t| now.signed_duration_since(t).num_seconds())
                        .unwrap_or(0);
                    Some(boottime_now + (-wall_delta).max(0))
                };
        }

        match b.state {
            BlockState::Active => {
                // §11: boot-ID-guarded monotonic downtime.
                let downtime = self.recovery_downtime(&b, now, boottime_now, &current_boot_id);
                b.elapsed_seconds = b.elapsed_at_heartbeat.unwrap_or(0);
                b.idle_since = Some(
                    b.last_heartbeat_ts
                        .unwrap_or(b.started_at.unwrap_or(b.created_at)),
                );
                b.idle_since_boottime = Some(
                    b.last_heartbeat_boottime
                        .unwrap_or(boottime_now - downtime.max(0)),
                );
                self.idle_boottime_anchor = Some(boottime_now - downtime.max(0));
                self.idle_uptime_anchor = Some(uptime_now.saturating_sub(downtime.max(0) as u64));
                if downtime <= self.settings.idle_autopause {
                    b.state = BlockState::PendingReentry;
                    b.pending_idle_span_seconds = None;
                    self.startup_presence_check = true;
                    let bref = b.clone();
                    self.run_tx(true, |eng| {
                        eng.persist_block(&bref)?;
                        eng.emit(
                            ev::IDLE_DETECTED,
                            Some(&bref.id),
                            serde_json::json!({"reason": "recovery", "downtime_seconds": downtime}),
                        )
                    })?;
                } else {
                    b.state = BlockState::Paused;
                    b.auto_paused = true;
                    b.remaining_ping_seconds = self
                        .next_ping_mono
                        .map(|np| (np - self.idle_boottime_anchor.unwrap_or(boottime_now)).max(0));
                    b.next_ping_at = None;
                    b.next_ping_boottime = None;
                    self.next_ping_mono = None;
                    b.pending_idle_span_seconds = None;
                    self.startup_presence_check = true;
                    let bref = b.clone();
                    self.run_tx(true, |eng| {
                        eng.persist_block(&bref)?;
                        eng.emit(
                            ev::AUTO_PAUSED,
                            Some(&bref.id),
                            serde_json::json!({"reason": "recovery", "downtime_seconds": downtime}),
                        )
                    })?;
                }
                self.hb_uptime_anchor = Some(uptime_now);
                self.block = Some(b);
            }
            BlockState::PendingReentry => {
                // §11: initialize idle_since_mono in all branches.
                let same_boot =
                    b.last_heartbeat_boot_id.as_deref() == Some(current_boot_id.as_str());
                if same_boot
                    && b.idle_since_boottime.is_some()
                    && boottime_now >= b.idle_since_boottime.unwrap_or(0)
                {
                    self.idle_boottime_anchor = b.idle_since_boottime;
                } else {
                    let wall_span = b
                        .idle_since
                        .or(b.last_heartbeat_ts)
                        .map(|t| now.signed_duration_since(t).num_seconds())
                        .unwrap_or(0)
                        .max(0);
                    self.idle_boottime_anchor = Some(boottime_now - wall_span);
                }
                let anchor = self.idle_boottime_anchor.unwrap_or(boottime_now);
                self.idle_uptime_anchor =
                    Some(uptime_now.saturating_sub((boottime_now - anchor).max(0) as u64));

                if b.pending_idle_span_seconds.is_some() {
                    // Mid-prompt crash (T52/T54): span already recorded and
                    // persisted — keep it claimable, re-present on presence.
                    self.startup_presence_check = true;
                    let bref = b.clone();
                    self.run_tx(true, |eng| {
                        eng.persist_block(&bref)?;
                        eng.emit(
                            ev::IDLE_DETECTED,
                            Some(&bref.id),
                            serde_json::json!({"reason": "recovery", "prompt_preserved": true}),
                        )
                    })?;
                } else {
                    let total_idle = boottime_now - anchor;
                    if total_idle <= self.settings.idle_autopause {
                        self.startup_presence_check = true;
                        let bref = b.clone();
                        self.run_tx(true, |eng| {
                            eng.persist_block(&bref)?;
                            eng.emit(
                                ev::IDLE_DETECTED,
                                Some(&bref.id),
                                serde_json::json!({"reason": "recovery", "total_idle_seconds": total_idle}),
                            )
                        })?;
                    } else {
                        b.state = BlockState::Paused;
                        b.auto_paused = true;
                        b.remaining_ping_seconds =
                            self.next_ping_mono.map(|np| (np - anchor).max(0));
                        b.next_ping_at = None;
                        b.next_ping_boottime = None;
                        self.next_ping_mono = None;
                        self.startup_presence_check = true;
                        let bref = b.clone();
                        self.run_tx(true, |eng| {
                            eng.persist_block(&bref)?;
                            eng.emit(
                                ev::AUTO_PAUSED,
                                Some(&bref.id),
                                serde_json::json!({"reason": "recovery", "total_idle_seconds": total_idle}),
                            )
                        })?;
                    }
                }
                self.hb_uptime_anchor = Some(uptime_now);
                self.block = Some(b);
            }
            BlockState::Paused => {
                // remaining_ping_seconds preserved (§11). For auto_paused,
                // initialize the idle anchor so the presence check works.
                if b.auto_paused && b.pending_idle_span_seconds.is_none() {
                    let same_boot =
                        b.last_heartbeat_boot_id.as_deref() == Some(current_boot_id.as_str());
                    if same_boot
                        && b.idle_since_boottime.is_some()
                        && boottime_now >= b.idle_since_boottime.unwrap_or(0)
                    {
                        self.idle_boottime_anchor = b.idle_since_boottime;
                    } else {
                        let wall_span = b
                            .idle_since
                            .map(|t| now.signed_duration_since(t).num_seconds())
                            .unwrap_or(0)
                            .max(0);
                        self.idle_boottime_anchor = Some(boottime_now - wall_span);
                    }
                    self.startup_presence_check = true;
                }
                if b.auto_paused && b.pending_idle_span_seconds.is_some() {
                    self.startup_presence_check = true;
                }
                self.hb_uptime_anchor = Some(uptime_now);
                self.block = Some(b);
            }
            BlockState::Pending => {
                self.block = Some(b);
            }
            _ => unreachable!("slot_block only returns non-terminal states"),
        }
        Ok(())
    }

    /// §11 monotonic downtime: same boot UUID ⇒ `boottime_now −
    /// last_heartbeat_boottime` (immune to wall-clock jumps, T47); else
    /// wall fallback clamped ≥ 0.
    fn recovery_downtime(
        &self,
        b: &Block,
        now: DateTime<Utc>,
        boottime_now: i64,
        current_boot_id: &str,
    ) -> i64 {
        if b.last_heartbeat_boot_id.as_deref() == Some(current_boot_id) {
            if let Some(lhb) = b.last_heartbeat_boottime {
                if boottime_now >= lhb {
                    return boottime_now - lhb;
                }
                return 0;
            }
        }
        // Reboot or missing anchor: wall fallback, clamped ≥ 0 (§2.4).
        let anchor = b.last_heartbeat_ts.or(b.started_at).unwrap_or(b.created_at);
        now.signed_duration_since(anchor).num_seconds().max(0)
    }

    // =====================================================================
    // Intent dispatch (§10)
    // =====================================================================

    /// Dispatch one intent envelope. Idempotent per `intent_id` for a
    /// ≥ 60 s window; duplicates return `E_IDEMPOTENT_REPLAY`
    /// (success-equivalent, §10.4).
    pub fn dispatch(&mut self, intent: IntentEnvelope) -> EngineResult<serde_json::Value> {
        self.dispatch_count += 1;
        if self.dispatch_count.is_multiple_of(128) {
            let now = self.now_wall();
            self.store
                .prune_dedup(&(now - chrono::Duration::seconds(DEDUP_WINDOW_SECONDS)))
                .ok();
        }
        let now = self.now_wall();
        let mut ack = serde_json::Value::Null;
        self.run_tx(true, |eng| {
            if eng.store.dedup_seen(&intent.intent_id, &now)? {
                return Err(EngineError::IdempotentReplay);
            }
            let result = eng.handle_intent(&intent)?;
            eng.store.insert_dedup(&intent.intent_id, &now)?;
            ack = result;
            Ok(())
        })?;
        Ok(ack)
    }

    /// Drain pending engine → surface events (§10.2).
    pub fn drain_outbox(&mut self) -> Vec<SurfaceEvent> {
        std::mem::take(&mut self.outbox)
    }

    // =====================================================================
    // Transaction helper
    // =====================================================================

    /// Run `f` inside one SQLite transaction at the requested durability
    /// (§11: FULL for event/state-transition commits, NORMAL for heartbeat
    /// and idle-onset writes). On error the transaction rolls back and any
    /// events pushed during `f` are removed from the outbox, so a failed
    /// intent leaves no visible trace (§13.10).
    pub(crate) fn run_tx<F>(&mut self, full: bool, f: F) -> EngineResult<()>
    where
        F: FnOnce(&mut Self) -> EngineResult<()>,
    {
        let mark = self.outbox.len();
        self.store.durability(full);
        self.store.begin()?;
        match f(self) {
            Ok(()) => match self.store.commit() {
                Ok(()) => {
                    self.store.durability(false);
                    Ok(())
                }
                Err(e) => {
                    self.outbox.truncate(mark);
                    self.store.rollback();
                    self.store.durability(false);
                    Err(e)
                }
            },
            Err(e) => {
                self.outbox.truncate(mark);
                self.store.rollback();
                self.store.durability(false);
                Err(e)
            }
        }
    }

    // =====================================================================
    // Clock conveniences
    // =====================================================================

    pub(crate) fn now_wall(&self) -> DateTime<Utc> {
        self.clocks.wall_now()
    }
    pub(crate) fn now_uptime(&self) -> u64 {
        self.clocks.uptime_mono_now()
    }
    pub(crate) fn now_boottime(&self) -> i64 {
        self.clocks.boottime_mono_now() as i64
    }
    pub(crate) fn now_boot_id(&self) -> String {
        self.clocks.boot_id()
    }

    // =====================================================================
    // Local-time helpers (v2 R7 — TK-V2-REVIEW.md)
    // =====================================================================

    /// Local calendar date of instant `t`: `(t + tz_offset)` projected onto
    /// the civil calendar. All persisted timestamps stay UTC.
    pub(crate) fn local_date(&self, t: DateTime<Utc>) -> chrono::NaiveDate {
        use chrono::TimeZone;
        let off = self.clocks.tzo_offset_seconds(t);
        chrono::Utc
            .timestamp_opt(t.timestamp() + off as i64, 0)
            .unwrap()
            .date_naive()
    }

    /// Local date as `YYYY-MM-DD`.
    pub(crate) fn local_date_string(&self, t: DateTime<Utc>) -> String {
        self.local_date(t).format("%Y-%m-%d").to_string()
    }

    /// `local_today` (§1.2): the local date of "now".
    pub(crate) fn local_today(&self) -> chrono::NaiveDate {
        self.local_date(self.now_wall())
    }

    /// WEEKLY bitmask bit for the local weekday of `t` (Mon=1 .. Sun=64).
    pub(crate) fn local_weekday_bit(&self, t: DateTime<Utc>) -> i64 {
        let d = self.local_date(t);
        1i64 << (d.weekday().num_days_from_monday() as u32)
    }

    /// Resolve a *local* naive datetime to a UTC instant. Two-pass DST
    /// handling per R7: the offset is re-checked at the candidate instant;
    /// real zones (hour-step DST) converge in one pass, the second is a
    /// safety net for hypothetical >1 h offsets.
    pub(crate) fn local_naive_to_utc(&self, local: chrono::NaiveDateTime) -> DateTime<Utc> {
        use chrono::TimeZone;
        let target = local.and_utc().timestamp();
        let mut est = Utc.timestamp_opt(target, 0).unwrap();
        for _ in 0..2 {
            let off = self.clocks.tzo_offset_seconds(est);
            est = Utc.timestamp_opt(target - off as i64, 0).unwrap();
        }
        est
    }

    /// Minutes since local midnight for instant `t`.
    pub(crate) fn local_minutes_of_day(&self, t: DateTime<Utc>) -> i64 {
        let off = self.clocks.tzo_offset_seconds(t);
        ((t.timestamp() + off as i64).rem_euclid(86_400)) / 60
    }

    /// Parse/validate an `HH:MM` 24h local time string to minutes of day.
    pub(crate) fn parse_hhmm(s: &str) -> Option<i64> {
        let mut parts = s.splitn(2, ':');
        let (h, m) = (parts.next()?, parts.next()?);
        if parts.next().is_some() {
            return None;
        }
        let h: i64 = h.parse().ok()?;
        let m: i64 = m.parse().ok()?;
        if !(0..=23).contains(&h) || !(0..=59).contains(&m) {
            return None;
        }
        Some(h * 60 + m)
    }

    // =====================================================================
    // Core derivations and helpers (§3.2, §3.7)
    // =====================================================================

    /// `elapsed_live` (§3.2): while ACTIVE,
    /// `elapsed_at_heartbeat + mono_delta_uptime(heartbeat_uptime_mono)`;
    /// otherwise the persisted `elapsed_seconds`.
    pub fn elapsed_live(&self) -> i64 {
        match (&self.block, self.hb_uptime_anchor) {
            (Some(b), Some(anchor)) if b.state == BlockState::Active => {
                let base = b.elapsed_at_heartbeat.unwrap_or(b.elapsed_seconds);
                let now = self.now_uptime();
                base + (now.saturating_sub(anchor) as i64)
            }
            (Some(b), _) => b.elapsed_seconds,
            (None, _) => 0,
        }
    }

    /// Stamp a heartbeat (§3.2 three-step atomic write, one of three cases).
    /// Mutates the in-memory block + anchors; the CALLER persists.
    pub(crate) fn stamp_heartbeat(&mut self, b: &mut Block, case: HbCase) {
        let live = match case {
            HbCase::Entry => b.elapsed_seconds,
            HbCase::Live => self.elapsed_live(),
            HbCase::Fixed => b.elapsed_seconds,
        };
        b.elapsed_seconds = live;
        b.elapsed_at_heartbeat = Some(live);
        b.last_heartbeat_ts = Some(self.now_wall());
        b.last_heartbeat_boottime = Some(self.now_boottime());
        b.last_heartbeat_boot_id = Some(self.now_boot_id());
        self.hb_uptime_anchor = Some(self.now_uptime());
    }

    /// Atomically schedule the ping-deadline triple (§3.2): wall + boottime
    /// persisted, mono mirrored in memory. Also logs `PING_SCHEDULED`.
    /// CALLER persists the block.
    pub(crate) fn set_ping_deadline(&mut self, b: &mut Block, delay: i64) -> EngineResult<()> {
        let delay = delay.max(1);
        let wall = self.now_wall();
        let bt = self.now_boottime();
        b.next_ping_at = Some(wall + chrono::Duration::seconds(delay));
        b.next_ping_boottime = Some(bt + delay);
        self.next_ping_mono = Some(bt + delay);
        b.ping_attempts = 0;
        // §4.3/§5.1: if the pre-warning point (deadline − prewarn) is
        // already in the past at scheduling time, skip it for this interval
        // and never fire it late — pre-stamp the dedupe token (T31).
        if b.prewarn_seconds > 0 && delay <= b.prewarn_seconds {
            b.prewarn_emitted_for_ping_boottime = Some(bt + delay);
        }
        let entity = b.id.clone();
        self.emit(
            ev::PING_SCHEDULED,
            Some(&entity),
            serde_json::json!({"delay_seconds": delay, "next_ping_at": b.next_ping_at}),
        )?;
        Ok(())
    }

    /// Atomically clear the ping-deadline triple (§3.2).
    pub(crate) fn clear_ping_deadline(&mut self, b: &mut Block) {
        b.next_ping_at = None;
        b.next_ping_boottime = None;
        self.next_ping_mono = None;
    }

    /// Atomically set the idle-anchor quadruple (§3.2): wall + boottime
    /// persisted, both monos mirrored in memory; back-dated by
    /// `observed_idle` seconds (the onset is when input last happened).
    pub(crate) fn set_idle_onset(&mut self, b: &mut Block, observed_idle: u64) {
        let wall = self.now_wall();
        let bt = self.now_boottime();
        let up = self.now_uptime();
        b.idle_since = Some(wall - chrono::Duration::seconds(observed_idle as i64));
        b.idle_since_boottime = Some(bt - observed_idle as i64);
        self.idle_boottime_anchor = Some(bt - observed_idle as i64);
        self.idle_uptime_anchor = Some(up.saturating_sub(observed_idle));
    }

    /// Atomically clear the idle-anchor quadruple (§3.2) — sub-threshold
    /// return while ACTIVE, prompt disposition, resume, terminal states.
    pub(crate) fn clear_idle_anchors(&mut self, b: &mut Block) {
        b.idle_since = None;
        b.idle_since_boottime = None;
        self.idle_boottime_anchor = None;
        self.idle_uptime_anchor = None;
    }

    /// §4.2 global terminal rule (c): finalize a terminal block, assign the
    /// terminal state, and resolve the routine-instance link (v2 §1.3).
    /// CALLER persists.
    pub(crate) fn finish_terminal(
        &mut self,
        b: &mut Block,
        terminal: BlockState,
    ) -> EngineResult<()> {
        b.ended_at = Some(self.now_wall());
        b.next_ping_at = None;
        b.next_ping_boottime = None;
        self.next_ping_mono = None;
        b.remaining_ping_seconds = None;
        b.ping_outstanding = false;
        b.pending_idle_span_seconds = None;
        b.auto_paused = false;
        self.clear_idle_anchors(b);
        self.presence = 0;
        self.presence_anchor = None;
        self.ping_response_deadline = None;
        b.state = terminal;
        self.resolve_routine_link(b)
    }

    // =====================================================================
    // Events / persistence plumbing
    // =====================================================================

    /// Append to the persistent event log AND push the matching surface
    /// event (§3.4, §10.2). Must be called inside an open transaction.
    pub(crate) fn emit(
        &mut self,
        event_type: &str,
        entity_id: Option<&str>,
        payload: serde_json::Value,
    ) -> EngineResult<()> {
        let now = self.now_wall();
        self.store
            .append_event(&now, event_type, entity_id, &payload)?;
        self.outbox
            .push(SurfaceEvent::new(event_type, now, payload));
        Ok(())
    }

    /// Push a surface-only event (§10.2 names that are not §3.4 log types:
    /// `STATE_SNAPSHOT`, `BLOCK_UPDATED`, `RETURN_PROMPT_REQUIRED`,
    /// `TRIAGE_REQUIRED`, `ERROR`).
    pub(crate) fn emit_surface(&mut self, name: &str, payload: serde_json::Value) {
        let now = self.now_wall();
        self.outbox.push(SurfaceEvent::new(name, now, payload));
    }

    pub(crate) fn persist_block(&mut self, b: &Block) -> EngineResult<()> {
        self.store.update_block(b)
    }
    pub(crate) fn persist_day(&mut self, d: &Day) -> EngineResult<()> {
        self.store.update_day(d)
    }
    pub(crate) fn persist_obligation(&mut self, o: &Obligation) -> EngineResult<()> {
        self.store.update_obligation(o)
    }

    /// Surface a storage failure as an `ERROR` event (§13.11) — best effort.
    pub(crate) fn report_error(&mut self, context: &str, e: &EngineError) {
        let payload = serde_json::json!({"context": context, "error": e.to_string()});
        self.emit_surface("ERROR", payload);
    }

    // =====================================================================
    // Predicates
    // =====================================================================

    /// §6.8: triage is required for the open day when open obligations
    /// (FLOATING/PARKED) exist that were not dispositioned this day.
    pub fn triage_required(&self) -> bool {
        let Some(day) = &self.day else { return false };
        if day.triage_completed_at.is_some() {
            return false;
        }
        match self
            .store
            .obligations_in_states(&[ObligationState::Floating, ObligationState::Parked])
        {
            Ok(list) => list
                .iter()
                .any(|o| o.triaged_day_id.as_deref() != Some(day.id.as_str())),
            Err(_) => false,
        }
    }

    /// True when the triage gate blocks block-creating intents (§6.8).
    /// A live deferral window temporarily opens the gate.
    pub fn triage_gate_closed(&self) -> bool {
        self.triage_required()
            && self
                .day
                .as_ref()
                .and_then(|d| d.triage_deferred_at)
                .is_none()
    }

    pub(crate) fn require_open_day(&self) -> EngineResult<Day> {
        self.day
            .clone()
            .ok_or_else(|| precondition_failed("no day is OPEN (dispatch WAKE first)"))
    }

    pub(crate) fn require_slot_block(&self) -> EngineResult<Block> {
        self.block
            .clone()
            .ok_or_else(|| invalid_state("no block occupies the slot"))
    }

    // =====================================================================
    // Snapshot (§10.3)
    // =====================================================================

    /// Full state snapshot. `elapsed_live` and `remaining_seconds` are
    /// computed values with an `as_of_ts` anchor so surfaces interpolate
    /// locally at 1 Hz without re-querying (§5.4, §10.3).
    pub fn snapshot(&self) -> StateSnapshot {
        let now = self.now_wall();
        let boottime = self.now_boottime();
        let elapsed_live = self.elapsed_live();

        let prompt_pending = match &self.block {
            Some(b) => b.pending_idle_span_seconds.is_some(),
            None => false,
        };
        let can_claim = match &self.block {
            Some(b) => {
                b.state == BlockState::PendingReentry
                    && prompt_pending
                    && b.pending_idle_span_seconds.unwrap_or(i64::MAX)
                        <= self.settings.idle_autopause
            }
            None => false,
        };

        let day_view = self
            .day
            .as_ref()
            .map(|d| crate::api::day_view(d, self.triage_required(), now));
        let idle_onset_active = self.idle_boottime_anchor.is_some()
            && matches!(&self.block, Some(b) if b.state == BlockState::Active);
        let block_view = self.block.as_ref().map(|b| {
            let checklist = self.checklist_views(ChecklistParent::Block, &b.id);
            crate::api::block_view(
                b,
                elapsed_live,
                boottime,
                can_claim,
                prompt_pending,
                idle_onset_active,
                checklist,
            )
        });

        let floating_raw = self
            .store
            .obligations_in_states(&[ObligationState::Floating])
            .unwrap_or_default();
        let floating: Vec<ObligationView> = floating_raw
            .iter()
            .map(|o| {
                obligation_view(o, self.checklist_views(ChecklistParent::Obligation, &o.id))
            })
            .collect();
        let parked_raw = self
            .store
            .obligations_in_states(&[ObligationState::Parked])
            .unwrap_or_default();
        let parked: Vec<ObligationView> = parked_raw
            .iter()
            .map(|o| {
                obligation_view(o, self.checklist_views(ChecklistParent::Obligation, &o.id))
            })
            .collect();

        // v2 §5.2: today's instances, all templates, all alerts.
        let routines_today: Vec<RoutineInstanceView> = self
            .day
            .as_ref()
            .map(|d| self.store.routine_instances_for_day(&d.id))
            .unwrap_or_else(|| Ok(Vec::new()))
            .unwrap_or_default()
            .iter()
            .map(|i| {
                routine_instance_view(
                    i,
                    self.checklist_views(ChecklistParent::RoutineInstance, &i.id),
                )
            })
            .collect();
        let routine_templates: Vec<RoutineTemplateView> = self
            .store
            .routine_templates()
            .unwrap_or_default()
            .iter()
            .map(|t| {
                routine_template_view(
                    t,
                    self.checklist_views(ChecklistParent::RoutineTemplate, &t.id),
                )
            })
            .collect();
        let mut alerts: Vec<AlertView> = self
            .alerts
            .iter()
            .map(|a| alert_view(a, Some(a.id.as_str()) == self.legacy_alert_id.as_deref()))
            .collect();
        // Pending notices first (badge visibility), then enabled, then age.
        alerts.sort_by_key(|a| {
            (
                !a.pending_since.is_some(),
                !a.enabled,
                a.id.clone(),
            )
        });
        // Deprecated v1 §3.6 view over the migrated legacy row (R1).
        let recurring_check = self
            .alerts
            .iter()
            .find(|a| Some(&a.id) == self.legacy_alert_id.as_ref())
            .map(recurring_view);

        let stats = DayStats {
            blocks_completed: self
                .day
                .as_ref()
                .map(|d| {
                    self.store
                        .count_day_blocks(&d.id, BlockState::Completed)
                        .unwrap_or(0)
                })
                .unwrap_or(0),
            blocks_postponed: self
                .day
                .as_ref()
                .map(|d| {
                    self.store
                        .count_day_blocks(&d.id, BlockState::Postponed)
                        .unwrap_or(0)
                })
                .unwrap_or(0),
            obligations_floating: floating.len() as i64,
            total_obligation_minutes: self.store.floating_remaining_total().unwrap_or(0) / 60,
        };

        StateSnapshot {
            as_of_ts: now,
            boottime_mono: boottime,
            day: day_view,
            block: block_view,
            floating,
            parked,
            quiet_mode: self.settings.quiet_mode,
            recurring_check,
            routines_today,
            routine_templates,
            alerts,
            stats,
            settings: self.settings.to_map().into_iter().collect(),
        }
    }

    /// Checklist views for one parent (snapshot embedding, §5.2).
    fn checklist_views(
        &self,
        kind: ChecklistParent,
        id: &str,
    ) -> Vec<ChecklistItemView> {
        self.store
            .checklist_items(kind, id)
            .unwrap_or_default()
            .iter()
            .map(checklist_item_view)
            .collect()
    }

    /// History query (§9.4): newest-first, type-filtered event log.
    pub fn history(&self, q: &HistoryQuery) -> EngineResult<HistoryPage> {
        self.store.events(q)
    }

    /// §6.8: user-initiated main-window open re-closes an expired deferral
    /// (TRIAGE_REOPENED, badge-only per ADR-028 — never force-focuses).
    pub fn note_main_window_open(&mut self) {
        let Some(day) = self.day.clone() else { return };
        if !self.triage_required() {
            return;
        }
        if day.triage_deferred_at.is_none() {
            return;
        }
        let mut d = day;
        d.triage_deferred_at = None;
        let res = self.run_tx(true, |eng| {
            eng.persist_day(&d)?;
            eng.emit(
                ev::TRIAGE_REOPENED,
                Some(&d.id),
                serde_json::json!({"trigger": "main_window_open"}),
            )
        });
        if let Err(e) = res {
            self.report_error("note_main_window_open", &e);
        }
        self.day = Some(d);
    }

    pub fn settings(&self) -> &Settings {
        &self.settings
    }
}
