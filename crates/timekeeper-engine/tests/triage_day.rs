//! Day lifecycle + triage — §6.8, §7; AC #1/#15; tests T16, T18–T20, T26,
//! T29, T34, T39, T43.

mod common;

use common::{assert_code, Harness};
use serde_json::json;
use timekeeper_engine::model::ObligationState;

/// AC #1: a Day can be started and ended; no second Day while OPEN.
#[test]
fn day_start_end_single() {
    let mut h = Harness::new();
    h.wake();
    let e = h.err("WAKE", json!({}));
    assert_code(&e, "E_PRECONDITION_FAILED");
    h.sleep();
    // After sleep a new day may start.
    h.wake();
    assert!(h.snapshot().day.is_some());
}

/// AC #15 / T20: `WAKE` with zero obligations stamps `triage_completed_at`
/// and allows `CREATE_BLOCK` immediately.
#[test]
fn wake_with_zero_obligations_completes_triage() {
    let mut h = Harness::new();
    h.wake();
    let snap = h.snapshot();
    assert!(snap.day.unwrap().triage_completed_at.is_some());
    assert!(!h.engine.triage_required());
    assert!(!h.engine.triage_gate_closed());
    let _ = h.create_block("immediate", 900); // must succeed without triage
    assert!(h.has_logged("TRIAGE_COMPLETED"));
}

/// T16: create block (PENDING), then `SLEEP` → block DROPPED, no obligation.
#[test]
fn sleep_with_pending_block_drops_without_obligation() {
    let mut h = Harness::new();
    h.wake();
    h.create_block("t16", 900);
    h.sleep();
    assert!(h.has_logged("BLOCK_DROPPED"));
    let snap = h.snapshot();
    assert!(snap.floating.is_empty() && snap.parked.is_empty());
}

/// T43: triage completed → start → postpone → CREATE_BLOCK succeeds
/// immediately (mid-day postpone never re-closes the gate).
#[test]
fn midday_postpone_does_not_reclose_triage_gate() {
    let mut h = Harness::new();
    h.wake();
    h.seed_block("first", 1200);
    h.ok("POSTPONE", json!({})); // creates obligation mid-day
    h.create_block("second", 900); // must be allowed immediately
    assert!(h.has_logged("OBLIGATION_CREATED"));
}

/// T18/T26: deferral flow — defer opens the gate, main-window reopen closes
/// it, second defer hits E_TRIAGE_DEFERRED_LIMIT.
#[test]
fn triage_deferral_and_reopen_flow() {
    let mut h = Harness::new();
    // Seed obligations from a previous day.
    h.wake();
    h.seed_block("seed", 1200);
    h.ok("POSTPONE", json!({}));
    h.sleep();
    // New day: triage is required.
    h.wake();
    assert!(h.engine.triage_gate_closed());
    let e = h.err(
        "CREATE_BLOCK",
        json!({"title": "x", "planned_seconds": 900}),
    );
    assert_code(&e, "E_TRIAGE_REQUIRED");
    // Defer once — gate temporarily opens.
    h.ok("DEFER_TRIAGE", json!({}));
    assert!(!h.engine.triage_gate_closed());
    h.create_block("during-defer", 900); // allowed (T18)
    h.ok("DROP", json!({})); // clean up the slot
                             // Main-window open re-opens triage and re-closes the gate (T26).
    h.engine.note_main_window_open();
    let e = h.err(
        "CREATE_BLOCK",
        json!({"title": "y", "planned_seconds": 900}),
    );
    assert_code(&e, "E_TRIAGE_REQUIRED");
    // Second defer is spent.
    let e = h.err("DEFER_TRIAGE", json!({}));
    assert_code(&e, "E_TRIAGE_DEFERRED_LIMIT");
}

/// T34: after `triage_defer_reminder_seconds` the engine re-opens triage
/// badge-only (no surface force-open) and re-closes the gate.
#[test]
fn triage_reopen_on_timer() {
    let mut h = Harness::new();
    h.set("triage_defer_reminder_seconds", json!(1800));
    h.wake();
    h.seed_block("seed", 1200);
    h.ok("POSTPONE", json!({}));
    h.sleep();
    h.wake();
    h.ok("DEFER_TRIAGE", json!({}));
    h.clocks.advance(1801);
    h.tick_none();
    assert!(h.has_logged("TRIAGE_REOPENED"));
    assert!(h.engine.triage_gate_closed());
    let e = h.err(
        "CREATE_BLOCK",
        json!({"title": "z", "planned_seconds": 900}),
    );
    assert_code(&e, "E_TRIAGE_REQUIRED");
}

/// T39: `TRIAGE_DISPOSE` stamps `triaged_day_id`; a second dispose of the
/// same obligation is E_PRECONDITION_FAILED; completion follows the last
/// undispositioned obligation.
#[test]
fn triage_dispose_idempotence_and_completion() {
    let mut h = Harness::new();
    h.wake();
    h.seed_block("seed1", 1200);
    h.ok("POSTPONE", json!({})); // obligation 1 (mid-day, gate stays open)
    h.seed_block("seed2", 1200);
    h.ok("POSTPONE", json!({})); // obligation 2
    h.sleep();
    h.wake(); // two floating obligations, triage required
    assert!(h.engine.triage_gate_closed());
    let o1 = h.snapshot().floating[0].id.clone();
    let o2 = h.snapshot().floating[1].id.clone();
    // The initial WAKE with zero obligations already logged one
    // TRIAGE_COMPLETED (reason=empty); the disposition pass must add the
    // real one only when the last open obligation is handled.
    let completions_before = h.logged_count("TRIAGE_COMPLETED");
    assert_eq!(completions_before, 1);
    h.ok(
        "TRIAGE_DISPOSE",
        json!({"obligation_id": o1, "action": "keep"}),
    );
    let e = h.err(
        "TRIAGE_DISPOSE",
        json!({"obligation_id": o1, "action": "keep"}),
    );
    assert_code(&e, "E_PRECONDITION_FAILED");
    assert_eq!(h.logged_count("TRIAGE_COMPLETED"), 1);
    h.ok(
        "TRIAGE_DISPOSE",
        json!({"obligation_id": o2, "action": "drop"}),
    );
    assert_eq!(h.logged_count("TRIAGE_COMPLETED"), 2);
    assert!(!h.engine.triage_gate_closed());
}

/// T19: triage `promote` — 3 FLOATING dropped and 2 PARKED kept → Promote
/// available; PROMOTE succeeds; keep alone does not promote.
#[test]
fn triage_promote_rows() {
    let mut h = Harness::new();
    h.set("max_floating", json!(3));
    h.wake();
    // Five floating obligations + two parked (cap 3).
    for _i in 0..5 {
        h.seed_block("seed", 1200);
        h.ok("POSTPONE", json!({}));
    }
    h.sleep();
    h.wake(); // 3 FLOATING + 2 PARKED, triage required
    let snap = h.snapshot();
    assert_eq!(snap.floating.len(), 3);
    assert_eq!(snap.parked.len(), 2);
    let parked_id = snap.parked[0].id.clone();
    // Promoting a FLOATING item via triage is E_PRECONDITION_FAILED.
    let float_id = snap.floating[0].id.clone();
    let e = h.err(
        "TRIAGE_DISPOSE",
        json!({"obligation_id": float_id, "action": "promote"}),
    );
    assert_code(&e, "E_PRECONDITION_FAILED");
    // Promote a PARKED item (slots full at cap 3 → E_CAP_REACHED).
    let e = h.err(
        "TRIAGE_DISPOSE",
        json!({"obligation_id": parked_id, "action": "promote"}),
    );
    assert_code(&e, "E_CAP_REACHED");
    // Drop one floating to free a slot, then promote succeeds.
    h.ok(
        "TRIAGE_DISPOSE",
        json!({"obligation_id": float_id, "action": "drop"}),
    );
    h.ok(
        "TRIAGE_DISPOSE",
        json!({"obligation_id": parked_id, "action": "promote"}),
    );
    assert!(h.has_logged("OBLIGATION_PROMOTED"));
}

/// §6.9: on SLEEP all FLOATING obligations remain FLOATING; nothing is
/// deleted, shrunk, promoted or parked.
#[test]
fn sleep_preserves_floating_obligations() {
    let mut h = Harness::new();
    h.wake();
    h.seed_block("seed", 1200);
    h.ok("POSTPONE", json!({}));
    let before: Vec<_> = h
        .snapshot()
        .floating
        .iter()
        .map(|o| (o.id.clone(), o.remaining_seconds))
        .collect();
    h.sleep();
    let snap = h.snapshot();
    assert_eq!(snap.floating.len(), before.len());
    assert_eq!(snap.floating[0].id, before[0].0);
    assert_eq!(snap.floating[0].remaining_seconds, before[0].1);
}

/// T29: `DROP` on a PENDING block reverts the source obligation
/// (`SCHEDULED_BLOCK → FLOATING`), emitting `OBLIGATION_REVERTED`.
#[test]
fn pending_drop_reverts_source_obligation() {
    let mut h = Harness::new();
    h.wake();
    h.seed_block("src", 1200);
    h.ok("POSTPONE", json!({}));
    let ob_id = h.snapshot().floating[0].id.clone();
    let ack = h.ok("SCHEDULE_OBLIGATION", json!({"obligation_id": ob_id}));
    let block_id = ack["block_id"].as_str().unwrap().to_string();
    // Block is PENDING; dropping it reverts the obligation.
    h.ok("DROP", json!({}));
    assert!(h.has_logged("OBLIGATION_REVERTED"));
    assert!(h.has_logged("BLOCK_DROPPED"));
    let snap = h.snapshot();
    assert_eq!(snap.floating[0].id, ob_id);
    assert_eq!(snap.floating[0].state, ObligationState::Floating);
    let _ = block_id;
}

/// §7.2: the rolling day keeps counting past 24 h (no midnight reset).
#[test]
fn rolling_day_duration_exceeds_24h() {
    let mut h = Harness::new();
    h.wake();
    h.clocks.advance(90_000); // 25 h
    h.tick_none();
    let d = h.snapshot().day.unwrap();
    assert!(
        d.day_elapsed_seconds >= 89_999,
        "day must not reset at midnight"
    );
    assert_eq!(d.status, timekeeper_engine::model::DayStatus::Open);
}
