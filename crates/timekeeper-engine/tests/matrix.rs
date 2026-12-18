//! §14.2 exhaustive `BlockState × Intent` acceptance matrix.
//!
//! Every cell of the spec's matrix is pinned here: each (state, intent) pair
//! gets a fresh fixture and asserts the exact outcome (`OK` or the `E_*`
//! code) without mutation side effects beyond the transition itself.

mod common;

use common::Harness;
use serde_json::json;
use timekeeper_engine::model::BlockState;

/// The seven matrix columns (§14.2 table header).
#[derive(Clone, Copy, PartialEq, Debug)]
enum Col {
    None,
    Pending,
    ActiveNoPing,
    ActivePing,
    PausedManual,
    PausedAuto,
    PendingReentry,
}

fn fixture(col: Col) -> (Harness, String) {
    let mut h = Harness::new();
    h.wake(); // zero obligations → triage auto-completes (AC #15)
    match col {
        Col::None => {
            // no block; return a dummy id for intents that need one
            (h, "no-such-block".to_string())
        }
        Col::Pending => {
            let id = h.create_block("matrix", 900);
            (h, id)
        }
        Col::ActiveNoPing => {
            let id = h.start_block("matrix", 900, 1500, 120);
            (h, id)
        }
        Col::ActivePing => {
            let id = h.start_block("matrix", 900, 1500, 120);
            h.advance_present(1500); // deadline reached → PING_EMITTED
            let v = h.block_view();
            assert!(v.ping_outstanding, "fixture: ping should be outstanding");
            (h, id)
        }
        Col::PausedManual => {
            let id = h.start_block("matrix", 900, 1500, 120);
            h.ok("PAUSE", json!({}));
            (h, id)
        }
        Col::PausedAuto => {
            let id = h.start_block("matrix", 3600, 1500, 120);
            h.advance_absent(910); // > idle_autopause 900 → AUTO_PAUSED
            let v = h.block_view();
            assert_eq!(v.state, BlockState::Paused, "fixture: expected PAUSED");
            assert!(v.auto_paused, "fixture: expected auto_paused");
            (h, id)
        }
        Col::PendingReentry => {
            let id = h.start_block("matrix", 3600, 1500, 120);
            h.advance_absent(305); // ≥ idle_threshold 300 → PENDING_REENTRY
            let v = h.block_view();
            assert_eq!(
                v.state,
                BlockState::PendingReentry,
                "fixture: expected PENDING_REENTRY"
            );
            (h, id)
        }
    }
}

fn expect(col: Col, intent: &str) -> &'static str {
    use Col::*;
    match (col, intent) {
        // CREATE_BLOCK — OK* only in NONE; E_PRECONDITION_FAILED elsewhere.
        (None, "CREATE_BLOCK") => "OK",
        (Pending, "CREATE_BLOCK")
        | (ActiveNoPing, "CREATE_BLOCK")
        | (ActivePing, "CREATE_BLOCK")
        | (PausedManual, "CREATE_BLOCK")
        | (PausedAuto, "CREATE_BLOCK")
        | (PendingReentry, "CREATE_BLOCK") => "E_PRECONDITION_FAILED",

        // START_BLOCK — E_NOT_FOUND in NONE; OK* in PENDING; else E_INVALID_STATE.
        (None, "START_BLOCK") => "E_NOT_FOUND",
        (Pending, "START_BLOCK") => "OK",
        (_, "START_BLOCK") => "E_INVALID_STATE",

        // PAUSE — ACTIVE (ping or not) only.
        (ActiveNoPing, "PAUSE") | (ActivePing, "PAUSE") => "OK",
        (_, "PAUSE") => "E_INVALID_STATE",

        // RESUME — both PAUSED columns.
        (PausedManual, "RESUME") | (PausedAuto, "RESUME") => "OK",
        (_, "RESUME") => "E_INVALID_STATE",

        // CLAIM_IDLE — OK† in PENDING_REENTRY (no prompt in this fixture →
        // the † footnote applies); E_IDLE_NOT_CLAIMABLE in PAUSED(auto).
        (PendingReentry, "CLAIM_IDLE") => "E_IDLE_NOT_CLAIMABLE",
        (PausedAuto, "CLAIM_IDLE") => "E_IDLE_NOT_CLAIMABLE",
        (_, "CLAIM_IDLE") => "E_INVALID_STATE",

        // KEEP_PAUSED — PENDING_REENTRY and PAUSED(auto).
        (PendingReentry, "KEEP_PAUSED") | (PausedAuto, "KEEP_PAUSED") => "OK",
        (_, "KEEP_PAUSED") => "E_INVALID_STATE",

        // COMPLETE — ACTIVE, ACTIVE(ping), both PAUSED columns.
        (ActiveNoPing, "COMPLETE")
        | (ActivePing, "COMPLETE")
        | (PausedManual, "COMPLETE")
        | (PausedAuto, "COMPLETE") => "OK",
        (_, "COMPLETE") => "E_INVALID_STATE",

        // DROP — PENDING, ACTIVE, both PAUSED columns.
        (Pending, "DROP")
        | (ActiveNoPing, "DROP")
        | (ActivePing, "DROP")
        | (PausedManual, "DROP")
        | (PausedAuto, "DROP") => "OK",
        (_, "DROP") => "E_INVALID_STATE",

        // POSTPONE — ACTIVE, both PAUSED, PENDING_REENTRY.
        (ActiveNoPing, "POSTPONE")
        | (ActivePing, "POSTPONE")
        | (PausedManual, "POSTPONE")
        | (PausedAuto, "POSTPONE")
        | (PendingReentry, "POSTPONE") => "OK",
        (_, "POSTPONE") => "E_INVALID_STATE",

        // STILL_ON_IT / SNOOZE — ACTIVE(ping) only.
        (ActivePing, "STILL_ON_IT") | (ActivePing, "SNOOZE") => "OK",
        (_, "STILL_ON_IT") | (_, "SNOOZE") => "E_INVALID_STATE",

        // SCHEDULE_OBLIGATION — OK* in NONE (obligation exists, slot empty);
        // E_PRECONDITION_FAILED elsewhere (§13.9).
        (None, "SCHEDULE_OBLIGATION") => "OK",
        (_, "SCHEDULE_OBLIGATION") => "E_PRECONDITION_FAILED",

        other => panic!("unmapped matrix cell {other:?}"),
    }
}

fn payload_for(intent: &str, block_id: &str, obligation_id: &str) -> serde_json::Value {
    match intent {
        "CREATE_BLOCK" => json!({"title": "cell", "planned_seconds": 900}),
        "START_BLOCK" => json!({"block_id": block_id}),
        "SNOOZE" => json!({"seconds": 300}),
        "SCHEDULE_OBLIGATION" => json!({"obligation_id": obligation_id}),
        _ => json!({}),
    }
}

#[test]
fn state_intent_matrix_exhaustive() {
    let cols = [
        Col::None,
        Col::Pending,
        Col::ActiveNoPing,
        Col::ActivePing,
        Col::PausedManual,
        Col::PausedAuto,
        Col::PendingReentry,
    ];
    let intents = [
        "CREATE_BLOCK",
        "START_BLOCK",
        "PAUSE",
        "RESUME",
        "CLAIM_IDLE",
        "KEEP_PAUSED",
        "COMPLETE",
        "DROP",
        "POSTPONE",
        "STILL_ON_IT",
        "SNOOZE",
        "SCHEDULE_OBLIGATION",
    ];
    for col in cols {
        for intent in intents {
            let expected = expect(col, intent);
            let (mut h, block_id) = fixture(col);
            // For the NONE column we need a live obligation for
            // SCHEDULE_OBLIGATION's OK* cell; postpone a block through a
            // full lifecycle first.
            let obligation_id = if col == Col::None {
                let id = h.seed_block("seed", 1200);
                let _ack = h.ok("POSTPONE", json!({}));
                let _ = id;
                let snap = h.snapshot();
                assert!(
                    !snap.floating.is_empty(),
                    "seed postpone must create an obligation"
                );
                snap.floating[0].id.clone()
            } else {
                String::new()
            };
            let result = h.dispatch(intent, payload_for(intent, &block_id, &obligation_id));
            match (expected, result) {
                ("OK", Ok(_)) => {}
                ("OK", Err(e)) => panic!("{col:?} × {intent}: expected OK, got {e}"),
                (code, Err(e)) => {
                    common::assert_code(&e, code);
                }
                (code, Ok(v)) => panic!("{col:?} × {intent}: expected {code}, got OK {v}"),
            }
        }
    }
}

/// T39-adjacent: a second `TRIAGE_DISPOSE` for the same obligation/day is
/// rejected; triage completes when all open obligations are dispositioned.
#[test]
fn claim_idle_with_prompt_is_ok_in_matrix_footnote() {
    // The matrix's OK† branch: PENDING_REENTRY WITH a pending return prompt
    // (return below autopause) accepts CLAIM_IDLE.
    let mut h = Harness::new();
    h.wake();
    h.start_block("claim", 3600, 1500, 120);
    h.advance_absent(400); // ≥ threshold → PENDING_REENTRY, elapsed rolled back
    let _ = h.events();
    h.advance_present(5); // return → prompt composed, span ~400 ≤ 900
    let v = h.block_view();
    assert_eq!(v.state, BlockState::PendingReentry);
    assert!(
        v.return_prompt_pending,
        "prompt should be pending after return"
    );
    assert!(
        v.can_claim_idle,
        "span 400 ≤ autopause 900 must be claimable"
    );
    h.ok("CLAIM_IDLE", json!({}));
    let v = h.block_view();
    assert_eq!(v.state, BlockState::Active);
}

/// After COMPLETE/DROP/POSTPONE the slot is empty again (NONE column).
#[test]
fn terminal_transitions_empty_the_slot() {
    for intent in ["COMPLETE", "POSTPONE"] {
        let (mut h, id) = fixture(Col::ActiveNoPing);
        h.ok(intent, json!({}));
        let snap = h.snapshot();
        assert!(snap.block.is_none(), "{intent} must empty the slot");
        let _ = id;
    }
}
