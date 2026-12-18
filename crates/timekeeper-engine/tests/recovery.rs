//! Crash recovery — §11; tests T12, T14, T24, T42, T44, T47, T48, T51,
//! T52, T54 and reboot detection. Uses file-backed stores so "kill" is a
//! real reopen of the same database with the same simulated clocks.

mod common;

use common::Harness;
use serde_json::json;
use timekeeper_engine::model::BlockState;

/// T12 / AC #8: kill while ACTIVE at t=0; restart +20 min → PAUSED
/// (auto_paused); restart +10 min → PENDING_REENTRY.
#[test]
fn t12_downtime_splits_on_idle_autopause() {
    // +10 min → PENDING_REENTRY.
    let mut h = Harness::new_file("t12a");
    h.wake();
    h.start_block("t12a", 3600, 1500, 0);
    h.clocks.advance(600); // process "dies"; time passes
    h.reopen();
    let v = h.block_view();
    assert_eq!(v.state, BlockState::PendingReentry);
    assert!(h.has_logged("IDLE_DETECTED"));
    assert_eq!(h.elapsed_live(), 0, "downtime MUST NOT accrue (§11)");

    // +20 min → PAUSED auto.
    let mut h = Harness::new_file("t12b");
    h.wake();
    h.start_block("t12b", 3600, 1500, 0);
    h.clocks.advance(1200);
    h.reopen();
    let v = h.block_view();
    assert_eq!(v.state, BlockState::Paused);
    assert!(v.auto_paused);
    assert!(h.has_logged("AUTO_PAUSED"));
}

/// T14: ACTIVE 20 min (interval 3600 so no events), kill, restart 5 s later
/// → downtime ≤ 30 s, PENDING_REENTRY, elapsed within one heartbeat of 1200.
#[test]
fn t14_heartbeat_bounds_crash_loss() {
    let mut h = Harness::new_file("t14");
    h.wake();
    h.start_block("t14", 3600, 3600, 0);
    h.advance_present(1200); // heartbeats run every 15 s
    let pre_crash = h.elapsed_live();
    assert_eq!(pre_crash, 1200);
    h.clocks.advance(5); // crash + 5 s
    h.reopen();
    let v = h.block_view();
    assert_eq!(v.state, BlockState::PendingReentry);
    let elapsed = h.elapsed_live();
    assert!(
        (1195..=1200).contains(&elapsed),
        "recovered elapsed within one heartbeat of 1200, got {elapsed}"
    );
}

/// T48: ACTIVE 10 min with zero dispositions, kill, restart → periodic
/// heartbeats persisted elapsed before the crash; recovered elapsed is
/// within one heartbeat interval of 600 (not 0).
#[test]
fn t48_periodic_heartbeats_survive_crash() {
    let mut h = Harness::new_file("t48");
    h.wake();
    h.start_block("t48", 7200, 3600, 0);
    h.advance_present(600);
    h.clocks.advance(2); // crash ~2 s after the last heartbeat
    h.reopen();
    let elapsed = h.elapsed_live();
    assert!(
        (595..=602).contains(&elapsed),
        "recovered within one heartbeat interval of 600, got {elapsed}"
    );
}

/// T51: 10 s past the last heartbeat → graceful `QUIT` (case-2 stamp) →
/// restart → recovered elapsed equals the exact pre-quit `elapsed_live`
/// (0 s lost).
#[test]
fn t51_graceful_quit_loses_nothing() {
    let mut h = Harness::new_file("t51");
    h.wake();
    h.start_block("t51", 3600, 1500, 0);
    h.advance_present(5); // 0 s — entry stamp at t=0
    h.clocks.advance(5); // 10 s past the entry heartbeat, no tick in between
    h.ok("QUIT", json!({})); // case-2 final stamp
    let pre = h.elapsed_live();
    h.reopen();
    assert_eq!(h.elapsed_live(), pre, "graceful QUIT loses 0 s (T51)");
}

/// T24: PAUSE 30 min, RESUME, kill 3 s later, restart → downtime ≈ 3 s ≤
/// idle_autopause → PENDING_REENTRY, elapsed preserved, NOT auto-paused.
#[test]
fn t24_resume_then_crash_is_reentry_not_autopause() {
    let mut h = Harness::new_file("t24");
    h.wake();
    h.start_block("t24", 3600, 1500, 0);
    h.advance_present(120);
    h.ok("PAUSE", json!({}));
    h.advance_present(1800);
    h.ok("RESUME", json!({}));
    h.clocks.advance(3); // crash 3 s after resume
    h.reopen();
    let v = h.block_view();
    assert_eq!(v.state, BlockState::PendingReentry);
    assert!(!v.auto_paused);
    assert!(
        (115..=125).contains(&h.elapsed_live()),
        "elapsed preserved, got {}",
        h.elapsed_live()
    );
}

/// T42: crash/quit-relaunch while the user is actively typing (observed idle
/// below debounce) → startup recovery immediately triggers the return path
/// instead of waiting for an idle→active edge.
#[test]
fn t42_active_user_at_launch_gets_prompt_immediately() {
    let mut h = Harness::new_file("t42");
    h.wake();
    h.start_block("t42", 3600, 1500, 0);
    h.advance_present(600);
    h.clocks.advance(200); // crash + 200 s
    h.reopen();
    assert_eq!(h.block_view().state, BlockState::PendingReentry);
    // User is actively typing at launch: first tick sees obs < debounce.
    h.tick_observed(0);
    let v = h.block_view();
    assert!(v.return_prompt_pending, "immediate return path (T42)");
    let page = h
        .engine
        .history(&timekeeper_engine::HistoryQuery {
            event_type: Some("IDLE_RETURN_PROMPTED".into()),
            limit: 1,
            offset: 0,
        })
        .unwrap();
    assert!(
        !page.rows.is_empty(),
        "IDLE_RETURN_PROMPTED re-emitted on presence"
    );
}

/// T44: crash with downtime > idle_autopause → restored PAUSED(auto) has
/// `next_ping_at = null` and `remaining_ping_seconds` preserved from the
/// idle anchor; `RESUME` uses the preserved remainder.
#[test]
fn t44_long_downtime_autopauses_with_preserved_remainder() {
    let mut h = Harness::new_file("t44");
    h.wake();
    h.start_block("t44", 3600, 1500, 0);
    h.advance_present(100); // 100 s into a 1500 s interval
    h.clocks.advance(1200); // crash; 20 min pass (> autopause 900)
    h.reopen();
    let v = h.block_view();
    assert_eq!(v.state, BlockState::Paused);
    assert!(v.auto_paused);
    assert!(
        v.next_ping_in_seconds.is_none(),
        "ping deadline cleared (T44)"
    );
    // remaining = next_ping_mono − idle_since_mono ≈ 1500 − 90: recovery
    // freezes the countdown against the idle onset (the §11 wall-clock
    // formula), so the 20-minute DOWNTIME consumes nothing of the interval —
    // matching the KEEP_PAUSED principle that disclaimed absence does not
    // consume the ping countdown (T44).
    h.ok("RESUME", json!({}));
    let v = h.block_view();
    let next_in = v.next_ping_in_seconds.unwrap();
    assert!(
        (1390..=1500).contains(&next_in),
        "resume uses the preserved remainder (~1410), got {next_in}"
    );
}

/// T47: crash with a +3600 s NTP wall-clock jump during 20 s downtime (same
/// boot, no reboot) → recovery matches `last_heartbeat_boot_id`, uses
/// `last_heartbeat_boottime` (downtime = 20 ≤ idle_autopause), restores the
/// ping deadline from `next_ping_boottime`, and places the block in
/// PENDING_REENTRY.
#[test]
fn t47_wall_jump_immune_recovery() {
    let mut h = Harness::new_file("t47");
    h.wake();
    h.start_block("t47", 3600, 1500, 0);
    h.advance_present(1000); // deadline at 1500 remains ~500 s away
    h.clocks.jump_wall(3600); // NTP jump while "down"
    h.clocks.advance(20); // 20 s real downtime
    h.reopen();
    let v = h.block_view();
    assert_eq!(
        v.state,
        BlockState::PendingReentry,
        "monotonic downtime 20 s"
    );
    // Ping deadline survives the jump: ~1500 − 1000 − 20 ≈ 480 s away,
    // restored from next_ping_boottime — NOT from the jumped wall clock
    // (which would put it 3600 s in the past → grace re-anchor).
    let next_in = v.next_ping_in_seconds.expect("retained deadline restored");
    assert!(
        (400..=500).contains(&next_in),
        "boottime-restored deadline ~480, got {next_in}"
    );
}

/// T52: return prompt pending after a 400 s absence → user types 150 s →
/// crash → restart → `pending_idle_span_seconds = 400` preserved, block
/// stays PENDING_REENTRY and remains claimable (not falsely auto-paused at
/// 550 s).
#[test]
fn t52_mid_prompt_crash_preserves_claim_window() {
    let mut h = Harness::new_file("t52");
    h.wake();
    h.start_block("t52", 3600, 1500, 0);
    h.advance_present(100);
    h.advance_absent(400);
    h.step_present(150); // prompt pending; presence accrues
    assert!(h.block_view().return_prompt_pending);
    h.clocks.advance(5); // crash
    h.reopen();
    let v = h.block_view();
    assert_eq!(v.state, BlockState::PendingReentry);
    let span = v.pending_idle_span_seconds.expect("span preserved");
    assert!(
        (390..=410).contains(&span),
        "persisted span ~400 preserved, got {span}"
    );
    assert!(v.return_prompt_pending, "prompt re-presented on recovery");
    // User present at launch → prompt re-offers the claim.
    h.tick_observed(0);
    let v = h.block_view();
    assert!(
        v.can_claim_idle,
        "claim eligibility survives the crash (T52)"
    );
}

/// T54: continue T52 — after restart with the preserved span, KEEP_PAUSED
/// works and `remaining_ping_seconds` is preserved from
/// `next_ping_mono − idle_since_mono` without error.
#[test]
fn t54_mid_prompt_recovery_keep_paused_works() {
    let mut h = Harness::new_file("t54");
    h.wake();
    h.start_block("t54", 3600, 1500, 0);
    h.advance_present(100);
    h.advance_absent(400);
    h.step_present(150);
    h.clocks.advance(5);
    h.reopen();
    h.tick_observed(0); // re-present
    h.ok("KEEP_PAUSED", json!({}));
    let v = h.block_view();
    assert_eq!(v.state, BlockState::Paused);
    assert!(!v.auto_paused);
    // remaining = next_ping_mono − idle_since_mono ≈ 1500 − 100 − 400 = 1000
    // (disclaimed idle must not consume the interval).
    h.ok("RESUME", json!({}));
    let v = h.block_view();
    let next_in = v.next_ping_in_seconds.unwrap();
    assert!(
        next_in >= 900,
        "remaining preserved from idle_since (T54), got {next_in}"
    );
}

/// Reboot detection (§11): after an OS reboot the boot UUID changes and
/// recovery falls back to wall-clock downtime, clamped ≥ 0.
#[test]
fn reboot_uses_wall_fallback() {
    let mut h = Harness::new_file("reboot");
    h.wake();
    h.start_block("rb", 3600, 1500, 0);
    h.advance_present(300);
    h.clocks.reboot(700); // rebooted 700 s after the crash
    h.reopen();
    let v = h.block_view();
    // Wall downtime 700 ≤ autopause → PENDING_REENTRY, elapsed from the
    // heartbeat checkpoint.
    assert_eq!(v.state, BlockState::PendingReentry);
    let elapsed = h.elapsed_live();
    assert!(
        (285..=300).contains(&elapsed),
        "wall-fallback recovery restores checkpointed elapsed, got {elapsed}"
    );
}

/// Recovery never resurrects an outstanding ping (§3.2: ping_outstanding is
/// false unless ACTIVE; §13.1: no double-ping on recovery).
#[test]
fn recovery_clears_outstanding_ping() {
    let mut h = Harness::new_file("pingrecover");
    h.wake();
    h.start_block("pr", 3600, 300, 0);
    h.advance_present(300); // ping outstanding
    assert!(h.block_view().ping_outstanding);
    h.clocks.advance(100); // crash
    h.reopen();
    let v = h.block_view();
    assert!(!v.ping_outstanding);
    assert_eq!(v.state, BlockState::PendingReentry);
    // The retained deadline is restored, not double-fired:
    let _ = v.next_ping_in_seconds;
    assert_eq!(h.logged_count("PING_EMITTED"), 1);
}
