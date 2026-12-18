//! Ping + pre-warning scheduling — §4.3, §5; AC #2; tests T4, T8, T21, T22,
//! T23, T31, T33, T45.

mod common;

use common::{assert_code, Harness};
use serde_json::json;
use timekeeper_engine::model::BlockState;

/// T8 / AC #2: planned 900, interval 300, prewarn 60 →
/// prewarn at 240 s, ping at 300 s, prewarn at 540 s, ping at 600 s.
#[test]
fn t8_prewarn_ping_cadence() {
    let mut h = Harness::new();
    h.wake();
    h.start_block("t8", 900, 300, 60);
    // Advance to 240: pre-warning must fire exactly here (±1 s tick).
    h.advance_present(239);
    let names = h.event_names();
    assert!(!names.iter().any(|n| n == "PREWARN_EMITTED"));
    h.step_present(1); // 240
    let names = h.event_names();
    assert_eq!(names.iter().filter(|n| **n == "PREWARN_EMITTED").count(), 1);
    // 240 → 299: no ping yet.
    h.advance_present(59);
    let names = h.event_names();
    assert!(!names.iter().any(|n| n == "PING_EMITTED"));
    h.step_present(1); // 300
    let names = h.event_names();
    assert_eq!(names.iter().filter(|n| **n == "PING_EMITTED").count(), 1);
    // Respond, then the next cycle: prewarn at 540, ping at 600.
    h.ok("STILL_ON_IT", json!({}));
    h.advance_present(239); // 539
    let names = h.event_names();
    assert!(!names.iter().any(|n| n == "PING_EMITTED"));
    h.step_present(1); // 540
    assert_eq!(
        h.event_names()
            .iter()
            .filter(|n| **n == "PREWARN_EMITTED")
            .count(),
        1
    );
    h.advance_present(59);
    h.step_present(1); // 600
    assert_eq!(
        h.event_names()
            .iter()
            .filter(|n| **n == "PING_EMITTED")
            .count(),
        1
    );
}

/// §5.1 dedupe: a pre-warning never double-fires for the same deadline, even
/// across many ticks inside the prewarn window.
#[test]
fn prewarn_emits_once_per_deadline() {
    let mut h = Harness::new();
    h.wake();
    h.start_block("dedupe", 3600, 1500, 120);
    h.advance_present(1500); // pass the prewarn point and the ping point
    assert_eq!(h.logged_count("PREWARN_EMITTED"), 1);
    assert_eq!(h.logged_count("PING_EMITTED"), 1);
}

/// T31: `SNOOZE(60)` with `prewarn_seconds = 120` → pre-warning skipped
/// (not fired late); ping fires at +60 s.
#[test]
fn t31_snooze_skips_late_prewarn() {
    let mut h = Harness::new();
    h.wake();
    h.start_block("t31", 900, 300, 120);
    h.advance_present(300); // ping due (first interval legitimately pre-warned at 180)
    assert!(h.block_view().ping_outstanding);
    let prewarns_before = h.logged_count("PREWARN_EMITTED");
    let pings_before = h.logged_count("PING_EMITTED");
    assert_eq!(prewarns_before, 1);
    let _ = h.events(); // drain: the first interval's events are history
                        // Snooze 60 < prewarn 120 → the snoozed interval's pre-warning point is
                        // already in the past → skipped, never fired late.
    h.ok("SNOOZE", json!({"seconds": 60}));
    let _ = h.events(); // the SNOOZE's own PING_SCHEDULED/PING_RESPONDED
    h.advance_present(60);
    let names = h.event_names();
    assert!(
        !names.iter().any(|n| n.as_str() == "PREWARN_EMITTED"),
        "pre-warning must be skipped for the snoozed interval"
    );
    assert_eq!(h.logged_count("PING_EMITTED"), pings_before + 1);
    assert_eq!(h.logged_count("PREWARN_EMITTED"), prewarns_before);
}

/// §4.2 ping timeout: 300 s unanswered → re-emit (attempt 1), re-emit
/// (attempt 2), then auto-snooze with `PING_RESPONDED(auto = true)` and a
/// fresh deadline at +default_snooze_seconds.
#[test]
fn ping_timeout_reemit_then_auto_snooze() {
    let mut h = Harness::new();
    h.wake();
    h.start_block("timeout", 3600, 300, 0);
    h.advance_present(300); // ping emitted
    assert!(h.block_view().ping_outstanding);
    h.advance_present(300); // first timeout
    assert_eq!(h.logged_count("PING_REEMITTED"), 1);
    h.advance_present(300); // second timeout
    assert_eq!(h.logged_count("PING_REEMITTED"), 2);
    h.advance_present(300); // third timeout → auto-snooze
    assert_eq!(h.logged_count("PING_REEMITTED"), 2);
    let v = h.block_view();
    assert!(!v.ping_outstanding, "ping must clear after auto-snooze");
    assert_eq!(h.snapshot().stats.blocks_completed, 0);
    // New deadline = 300 (default_snooze_seconds) after the auto-response.
    let next_in = v.next_ping_in_seconds.unwrap();
    assert!(
        next_in > 0 && next_in <= 300,
        "next ping should be ≤ default_snooze away, got {next_in}"
    );
    // And the cycle continues.
    h.advance_present(300);
    assert_eq!(h.logged_count("PING_EMITTED"), 2);
}

/// §13.1: never two overlapping pings — emission is suppressed while one is
/// outstanding, across ticks and re-emits.
#[test]
fn no_overlapping_pings() {
    let mut h = Harness::new();
    h.wake();
    h.start_block("overlap", 3600, 300, 0);
    h.advance_present(1100); // past 3 re-emit timeouts, before auto-snooze
    assert_eq!(h.logged_count("PING_EMITTED"), 1);
    assert!(h.block_view().ping_outstanding);
}

/// T21: `SET_QUIET_MODE {true}` suppresses pings and emits
/// `QUIET_MODE_CHANGED`.
#[test]
fn t21_quiet_mode_suppresses_pings() {
    let mut h = Harness::new();
    h.wake();
    h.start_block("quiet", 3600, 300, 60);
    h.ok("SET_QUIET_MODE", json!({"enabled": true}));
    h.advance_present(600);
    assert_eq!(h.logged_count("PING_EMITTED"), 0);
    assert_eq!(h.logged_count("PREWARN_EMITTED"), 0);
    assert_eq!(h.logged_count("QUIET_MODE_CHANGED"), 1);
}

/// T33: quiet with an outstanding ping clears it with
/// `PING_RESPONDED(disposition=quiet_mode)`; disabling when overdue
/// re-anchors to +reentry_grace_seconds instead of firing immediately.
#[test]
fn t33_quiet_mode_ping_cleanup_and_reanchor() {
    let mut h = Harness::new();
    h.wake();
    h.start_block("t33", 3600, 300, 0);
    h.advance_present(300); // ping outstanding
    assert!(h.block_view().ping_outstanding);
    h.ok("SET_QUIET_MODE", json!({"enabled": true}));
    let v = h.block_view();
    assert!(!v.ping_outstanding);
    assert!(h.has_logged("QUIET_MODE_CHANGED"));
    // Overdue deadline while quiet → disabling re-anchors to +grace (60).
    h.advance_present(600); // well past the deadline, quiet suppresses
    h.ok("SET_QUIET_MODE", json!({"enabled": false}));
    let v = h.block_view();
    let next_in = v.next_ping_in_seconds.unwrap();
    assert!(
        next_in > 0 && next_in <= 60,
        "re-anchor must clamp to reentry_grace_seconds (60), got {next_in}"
    );
}

/// T22: 2 min into a 25-min interval, idle 6 min → `PENDING_REENTRY`;
/// `CLAIM_IDLE` → the next ping fires ~17 min after return (the remaining
/// interval is preserved, not the grace floor).
#[test]
fn t22_claim_preserves_remaining_ping_interval() {
    let mut h = Harness::new();
    h.wake();
    h.start_block("t22", 3600, 1500, 0);
    h.advance_present(120); // 2 min in
    h.advance_absent(400); // idle ≥ 300 → PENDING_REENTRY
    assert_eq!(h.block_view().state, BlockState::PendingReentry);
    h.advance_present(5); // return → prompt
    h.ok("CLAIM_IDLE", json!({}));
    let v = h.block_view();
    // Interval remaining ≈ 1500 − 120 − 400 ≈ 980; clamped to [grace, 1500].
    let next_in = v.next_ping_in_seconds.unwrap();
    assert!(
        (900..=1000).contains(&next_in),
        "expected ~980s to next ping, got {next_in}"
    );
}

/// T23: `PAUSE` 30 min into an interval; `RESUME` → next ping fires ~23 min
/// after resume (`remaining_ping_seconds` preserved), not at the grace floor.
#[test]
fn t23_pause_preserves_remaining_ping_interval() {
    let mut h = Harness::new();
    h.wake();
    h.start_block("t23", 3600, 1500, 0);
    h.advance_present(120); // 2 min in
    h.ok("PAUSE", json!({}));
    h.advance_present(1800); // paused 30 min (no ping accrual)
    assert_eq!(h.logged_count("PING_EMITTED"), 0);
    h.ok("RESUME", json!({}));
    let v = h.block_view();
    let next_in = v.next_ping_in_seconds.unwrap();
    assert!(
        (1320..=1380).contains(&next_in),
        "expected ~1380s to next ping (1500 − 120), got {next_in}"
    );
    // and remaining_ping_seconds cleared on resume:
    assert!(v.state == BlockState::Active);
}

/// T4: planned 60, elapsed 65 → timer shows 65 (no clamp), `OVERTIME_STARTED`
/// once per upward crossing; no second emission at 70.
#[test]
fn t4_overtime_starts_once_per_crossing() {
    let mut h = Harness::new();
    h.wake();
    h.start_block("t4", 60, 1500, 0);
    h.advance_present(65);
    let v = h.block_view();
    assert_eq!(v.elapsed_live, 65, "elapsed must not clamp at planned");
    assert!(v.overtime_started);
    assert_eq!(h.logged_count("OVERTIME_STARTED"), 1);
    h.advance_present(5); // 70
    assert_eq!(
        h.logged_count("OVERTIME_STARTED"),
        1,
        "one per upward crossing"
    );
    let v = h.block_view();
    // v2 §2.1: remaining_seconds is Option (untimed = null).
    assert_eq!(v.remaining_seconds, Some(0));
}

/// T45: ACTIVE 10 s past the last heartbeat → `POSTPONE` uses `elapsed_live`
/// (not the stale checkpoint), preserving exact remaining seconds.
#[test]
fn t45_postpone_uses_elapsed_live() {
    let mut h = Harness::new();
    h.wake();
    // Heartbeat interval 15 s: stamp an entry heartbeat at t=0.
    h.start_block("t45", 1000, 1500, 0);
    h.advance_present(10); // 10 s, no periodic heartbeat yet (interval 15)
    let ack = h.ok("POSTPONE", json!({}));
    assert_eq!(
        ack["remaining_seconds"], 990,
        "postpone must use elapsed_live"
    );
    let snap = h.snapshot();
    assert_eq!(snap.floating[0].remaining_seconds, Some(990));
}

/// §5.5: pings are suppressed while no Day is OPEN.
#[test]
fn pings_suppressed_without_open_day() {
    let mut h = Harness::new();
    h.wake();
    h.start_block("dayless", 3600, 300, 0);
    h.ok("PAUSE", json!({}));
    h.sleep(); // resolves the paused block (remaining ≥ min_chunk → POSTPONED)
    h.clocks.advance(1000);
    h.tick_none();
    assert_eq!(h.logged_count("PING_EMITTED"), 0);
}

/// Ping is dismissible without disposition ONLY via Snooze (§5.2): Esc in the
/// UI maps to SNOOZE(default_snooze_seconds).
#[test]
fn snooze_bounds() {
    let mut h = Harness::new();
    h.wake();
    h.start_block("bounds", 3600, 300, 0);
    h.advance_present(300);
    let e = h.err("SNOOZE", json!({"seconds": 30}));
    assert_code(&e, "E_PRECONDITION_FAILED");
    let e = h.err("SNOOZE", json!({"seconds": 1900}));
    assert_code(&e, "E_PRECONDITION_FAILED");
    h.ok("SNOOZE", json!({"seconds": 300}));
}
