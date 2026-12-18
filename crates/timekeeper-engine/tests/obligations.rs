//! Obligation queue — §6; AC #4–#7; tests T5, T9, T10, T11, T17, T29 and
//! the cap / shrink / promote / lineage rules.

mod common;

use common::{assert_code, Harness};
use serde_json::json;
use timekeeper_engine::model::ObligationState;

/// AC #4 / T9: postpone with 400 s remaining → FLOATING obligation with
/// `remaining_seconds = 400`, block POSTPONED.
#[test]
fn ac4_postpone_creates_floating_obligation() {
    let mut h = Harness::new();
    h.wake();
    h.start_block("ac4", 900, 1500, 0);
    h.advance_present(500); // 400 remaining
    h.ok("POSTPONE", json!({}));
    let snap = h.snapshot();
    assert_eq!(snap.floating.len(), 1);
    let o = &snap.floating[0];
    assert_eq!(o.remaining_seconds, Some(400));
    assert_eq!(o.state, ObligationState::Floating);
    assert!(h.has_logged("BLOCK_POSTPONED"));
    assert!(h.has_logged("OBLIGATION_CREATED"));
}

/// AC #5 / T9: postpone with 40 s remaining (< min_chunk) → block DROPPED,
/// no obligation (ADR-020).
#[test]
fn ac5_postpone_below_min_chunk_drops() {
    let mut h = Harness::new();
    h.wake();
    h.start_block("ac5", 900, 1500, 0);
    h.advance_present(860); // 40 remaining < min_chunk 60
    h.ok("POSTPONE", json!({}));
    let snap = h.snapshot();
    assert!(snap.floating.is_empty() && snap.parked.is_empty());
    assert!(h.has_logged("BLOCK_DROPPED"));
    assert!(!h.has_logged("OBLIGATION_CREATED"));
}

/// T5: overtime block (65 s elapsed / 60 planned) postpone → DROPPED with
/// zero debt.
#[test]
fn t5_overtime_postpone_is_drop() {
    let mut h = Harness::new();
    h.wake();
    h.start_block("t5", 60, 1500, 0);
    h.advance_present(65);
    h.ok("POSTPONE", json!({}));
    assert!(h.has_logged("BLOCK_DROPPED"));
    let snap = h.snapshot();
    assert!(snap.floating.is_empty() && snap.parked.is_empty());
}

/// AC #6: with `max_floating = 5`, a sixth postpone creates a PARKED
/// obligation and no FLOATING above the cap exists.
#[test]
fn ac6_cap_overflow_is_parked_not_rejected() {
    let mut h = Harness::new();
    h.wake();
    for _i in 0..5 {
        h.seed_block("cap", 1200);
        h.ok("POSTPONE", json!({}));
    }
    let snap = h.snapshot();
    assert_eq!(snap.floating.len(), 5);
    h.seed_block("sixth", 1200);
    h.ok("POSTPONE", json!({}));
    let snap = h.snapshot();
    assert_eq!(snap.floating.len(), 5, "no FLOATING above cap");
    assert_eq!(snap.parked.len(), 1, "overflow is created PARKED");
    assert!(h.has_logged("OBLIGATION_PARKED"));
}

/// AC #7: `SHRINK_OBLIGATION` to 600 updates remaining and logs
/// `OBLIGATION_SHRUNK`.
#[test]
fn ac7_shrink_updates_and_logs() {
    let mut h = Harness::new();
    h.wake();
    h.seed_block("shrink", 1200);
    h.ok("POSTPONE", json!({})); // 1200 remaining
    let id = h.snapshot().floating[0].id.clone();
    h.ok(
        "SHRINK_OBLIGATION",
        json!({"obligation_id": id, "seconds": 600}),
    );
    assert_eq!(h.snapshot().floating[0].remaining_seconds, Some(600));
    assert!(h.has_logged("OBLIGATION_SHRUNK"));
}

/// §6.5 shrink floor: bounded to `[min(min_chunk, current), current]`.
#[test]
fn shrink_floor_binds_to_min_chunk() {
    let mut h = Harness::new();
    h.wake();
    h.seed_block("floor", 1200);
    h.ok("POSTPONE", json!({}));
    let id = h.snapshot().floating[0].id.clone();
    // min_chunk is 60 → shrink to 10 clamps up to 60.
    h.ok(
        "SHRINK_OBLIGATION",
        json!({"obligation_id": id, "seconds": 10}),
    );
    assert_eq!(h.snapshot().floating[0].remaining_seconds, Some(60));
}

/// T10: floating 5 + parked 2 → SHRINK and DROP on a PARKED item succeed.
#[test]
fn t10_shrink_drop_parked() {
    let mut h = Harness::new();
    h.wake();
    for _ in 0..7 {
        h.seed_block("seed", 1200);
        h.ok("POSTPONE", json!({}));
    }
    let snap = h.snapshot();
    assert_eq!(snap.floating.len(), 5);
    assert_eq!(snap.parked.len(), 2);
    let p1 = snap.parked[0].id.clone();
    let p2 = snap.parked[1].id.clone();
    h.ok(
        "SHRINK_OBLIGATION",
        json!({"obligation_id": p1, "seconds": 600}),
    );
    h.ok("DROP_OBLIGATION", json!({"obligation_id": p2}));
    assert!(h.has_logged("OBLIGATION_DROPPED"));
    let snap = h.snapshot();
    assert_eq!(snap.parked.len(), 1);
}

/// T11: promote at cap → `E_CAP_REACHED`; after dropping a FLOATING item the
/// same promote succeeds (ADR-022: explicit promotion only).
#[test]
fn t11_promote_cap_logic() {
    let mut h = Harness::new();
    h.wake();
    for _ in 0..6 {
        h.seed_block("seed", 1200);
        h.ok("POSTPONE", json!({}));
    }
    let snap = h.snapshot();
    let parked = snap.parked[0].id.clone();
    let floating = snap.floating[0].id.clone();
    let e = h.err("PROMOTE_OBLIGATION", json!({"obligation_id": parked}));
    assert_code(&e, "E_CAP_REACHED");
    h.ok("DROP_OBLIGATION", json!({"obligation_id": floating}));
    h.ok("PROMOTE_OBLIGATION", json!({"obligation_id": parked}));
    assert!(h.has_logged("OBLIGATION_PROMOTED"));
    // Promoting a FLOATING item is E_INVALID_STATE.
    let snap = h.snapshot();
    let e = h.err(
        "PROMOTE_OBLIGATION",
        json!({"obligation_id": snap.floating[0].id}),
    );
    assert_code(&e, "E_INVALID_STATE");
}

/// T17: obligation `postpone_count = 3` → schedule → block `postpone_count
/// = 3` → postpone → new obligation `postpone_count = 4`; source obligation
/// `SUPERSEDED`; the repetition signal appears (§6.7).
#[test]
fn t17_lineage_postpone_counts_and_supersede() {
    let mut h = Harness::new();
    h.wake();
    // Build postpone_count 3 on an obligation lineage.
    h.seed_block("t17", 3600);
    h.ok("POSTPONE", json!({})); // ob1, count 1
    let mut ob = h.snapshot().floating[0].id.clone();
    for _ in 0..2 {
        let ack = h.ok("SCHEDULE_OBLIGATION", json!({"obligation_id": ob}));
        let block_id = ack["block_id"].as_str().unwrap().to_string();
        h.ok("START_BLOCK", json!({"block_id": block_id}));
        h.ok("POSTPONE", json!({})); // supersede old, create count+1
        ob = h.snapshot().floating[0].id.clone();
    }
    let snap = h.snapshot();
    assert_eq!(snap.floating[0].postpone_count, 3);
    assert!(!snap.floating[0].repetition_flag);
    // Schedule + postpone once more → count 4 → repetition flag appears.
    let ack = h.ok("SCHEDULE_OBLIGATION", json!({"obligation_id": ob}));
    let block_id = ack["block_id"].as_str().unwrap().to_string();
    h.ok("START_BLOCK", json!({"block_id": block_id}));
    h.ok("POSTPONE", json!({}));
    assert!(h.has_logged("OBLIGATION_SUPERSEDED"));
    let snap = h.snapshot();
    assert_eq!(snap.floating[0].postpone_count, 4);
    assert!(
        snap.floating[0].repetition_flag,
        "§6.7 repetition signal at count >= 4"
    );
}

/// §6.4: SCHEDULE_OBLIGATION copies remaining → planned, marks the
/// obligation SCHEDULED_BLOCK, and terminal block states resolve lineage:
/// COMPLETED here.
#[test]
fn schedule_then_complete_resolves_lineage() {
    let mut h = Harness::new();
    h.wake();
    h.seed_block("lineage", 1200);
    h.ok("POSTPONE", json!({}));
    let ob = h.snapshot().floating[0].id.clone();
    let ack = h.ok("SCHEDULE_OBLIGATION", json!({"obligation_id": ob}));
    let block_id = ack["block_id"].as_str().unwrap().to_string();
    assert_eq!(h.snapshot().floating.len(), 0);
    h.ok("START_BLOCK", json!({"block_id": block_id}));
    h.ok("COMPLETE", json!({}));
    assert!(h.has_logged("BLOCK_COMPLETED"));
    let snap = h.snapshot();
    assert!(snap.floating.is_empty() && snap.parked.is_empty());
}

/// §3.3: lowering `max_floating` below the live count does not silently park
/// existing items — they drain naturally.
#[test]
fn lowering_cap_does_not_park_existing() {
    let mut h = Harness::new();
    h.wake();
    for _ in 0..5 {
        h.seed_block("cap", 1200);
        h.ok("POSTPONE", json!({}));
    }
    h.set("max_floating", json!(2));
    let snap = h.snapshot();
    assert_eq!(snap.floating.len(), 5, "existing items stay FLOATING");
    // But a new postpone now overflows to PARKED (future creations only).
    h.seed_block("new", 1200);
    h.ok("POSTPONE", json!({}));
    assert_eq!(h.snapshot().floating.len(), 5);
    assert_eq!(h.snapshot().parked.len(), 1);
}

/// Drop requires no confirmation (ADR-010): `DROP` on an ACTIVE block is
/// immediate; the event log retains title/remaining for manual recovery.
#[test]
fn drop_is_immediate_and_logged() {
    let mut h = Harness::new();
    h.wake();
    h.seed_block("drop", 1200);
    h.advance_present(300);
    h.ok("DROP", json!({}));
    assert!(h.has_logged("BLOCK_DROPPED"));
    assert!(h.snapshot().block.is_none());
}
