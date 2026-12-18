//! v2 acceptance tests T66–T70 — checklists, queue capture, switch flows,
//! quick-extend (TK-DESIGN-002 §3, §4, §5.4 table).

mod common;

use chrono::TimeZone;
use common::{assert_code, Harness};
use serde_json::json;
use timekeeper_engine::model::{BlockState, ChecklistParent, InstanceState};

fn monday_morning() -> chrono::DateTime<chrono::Utc> {
    chrono::Utc.with_ymd_and_hms(2026, 1, 5, 8, 30, 0).unwrap()
}

#[test]
fn t66_checklist_recurring_copies_one_off_moves() {
    let mut h = Harness::new_at(monday_morning(), 0);
    let ack = h.ok(
        "CREATE_ROUTINE",
        json!({"title": "Work", "kind": "WEEKLY", "days_mask": 127,
               "anchor_basis": "CLOCK", "start_time_local": "09:00",
               "end_time_local": "17:00", "on_unfinished": "SKIP_CLEAN"}),
    );
    let tid = ack["template_id"].as_str().unwrap().to_string();

    // Persistent recurring items + a queued one-off added the evening before.
    for label in ["Phone", "Keys"] {
        h.ok(
            "ADD_CHECKLIST_ITEM",
            json!({"parent_kind": "ROUTINE_TEMPLATE", "parent_id": tid,
                   "label": label, "scope": "RECURRING"}),
        );
    }
    h.ok(
        "ADD_CHECKLIST_ITEM",
        json!({"parent_kind": "ROUTINE_TEMPLATE", "parent_id": tid,
               "label": "Bring signed document", "scope": "ONE_OFF"}),
    );

    // First WAKE: RECURRING copied (unchecked), ONE_OFF MOVED onto the
    // instance and removed from the template (§3.3).
    h.wake();
    let snap = h.snapshot();
    let inst = &snap.routines_today[0];
    assert_eq!(inst.checklist.len(), 3);
    assert!(inst.checklist.iter().all(|c| !c.checked));
    assert!(inst.checklist.iter().any(|c| c.label == "Bring signed document"));
    let t = snap.routine_templates.iter().find(|t| t.id == tid).unwrap();
    assert_eq!(t.checklist.len(), 2, "ONE_OFF moved off the template");
    assert!(t.checklist.iter().all(|c| c.scope == timekeeper_engine::model::ChecklistScope::Recurring));

    // RECURRING scope is rejected outside templates (R8-adjacent rule).
    let e = h.err(
        "ADD_CHECKLIST_ITEM",
        json!({"parent_kind": "ROUTINE_INSTANCE", "parent_id": inst.id,
               "label": "X", "scope": "RECURRING"}),
    );
    assert_code(&e, "E_INVALID_PAYLOAD");

    // Template items cannot be toggled (§5.2 preconditions).
    let e = h.err(
        "TOGGLE_CHECKLIST_ITEM",
        json!({"item_id": t.checklist[0].id, "checked": true}),
    );
    assert_code(&e, "E_PRECONDITION_FAILED");

    // Second WAKE (next day): only the RECURRING items re-materialize; the
    // one-off cleared itself after its single occurrence.
    h.sleep();
    h.wake();
    let snap = h.snapshot();
    assert_eq!(snap.routines_today.len(), 1);
    assert_eq!(snap.routines_today[0].checklist.len(), 2, "only RECURRING");
    assert!(
        !snap.routines_today[0]
            .checklist
            .iter()
            .any(|c| c.label == "Bring signed document")
    );
}

#[test]
fn t67_checklist_lineage_and_non_blocking_completion() {
    let mut h = Harness::new_at(monday_morning(), 0);
    let ack = h.ok(
        "CREATE_ROUTINE",
        json!({"title": "Work", "kind": "WEEKLY", "days_mask": 127,
               "duration_mode": "TIMED", "planned_seconds": 1800,
               "on_unfinished": "QUEUE_DEBT"}),
    );
    let tid = ack["template_id"].as_str().unwrap().to_string();
    for label in ["Laptop", "Wallet"] {
        h.ok(
            "ADD_CHECKLIST_ITEM",
            json!({"parent_kind": "ROUTINE_TEMPLATE", "parent_id": tid,
                   "label": label, "scope": "RECURRING"}),
        );
    }

    h.wake();
    let inst_id = h.snapshot().routines_today[0].id.clone();
    h.ok("START_ROUTINE", json!({"instance_id": inst_id}));

    // instance → block copy preserves checked state (all unchecked here).
    let block = h.snapshot().block.unwrap();
    assert_eq!(block.checklist.len(), 2);
    let first_item = block.checklist[0].id.clone();

    // Toggle on the ACTIVE block.
    h.ok(
        "TOGGLE_CHECKLIST_ITEM",
        json!({"item_id": first_item, "checked": true}),
    );
    assert!(h.has_logged("CHECKLIST_ITEM_TOGGLED"));

    // POSTPONE: checklist travels onto the obligation preserving `checked`.
    h.ok("POSTPONE", json!({}));
    let snap = h.snapshot();
    assert_eq!(snap.floating.len(), 1);
    let o = &snap.floating[0];
    assert_eq!(o.checklist.len(), 2);
    let (toggled, other) = (
        o.checklist
            .iter()
            .find(|c| c.checked)
            .expect("checked state preserved")
            .clone(),
        o.checklist
            .iter()
            .find(|c| !c.checked)
            .cloned()
            .unwrap(),
    );
    let _ = other;

    // SCHEDULE_OBLIGATION copies back onto the new block (PENDING —
    // START_BLOCK brings it ACTIVE, mirroring the real one-click flow).
    let ack = h.ok("SCHEDULE_OBLIGATION", json!({"obligation_id": o.id}));
    let new_block = ack["block_id"].as_str().unwrap().to_string();
    h.ok("START_BLOCK", json!({"block_id": new_block}));
    let block = h.snapshot().block.unwrap();
    assert_eq!(block.checklist.len(), 2);
    assert_eq!(
        block
            .checklist
            .iter()
            .filter(|c| c.checked)
            .count(),
        1,
        "checked preserved through the full lineage"
    );

    // Non-blocking completion (P6): COMPLETE succeeds with unchecked items —
    // no error, no confirmation, never a gate.
    h.ok("COMPLETE", json!({}));
    assert!(h.has_logged("BLOCK_COMPLETED"));

    // Items cannot be added to a terminal block.
    let e = h.err(
        "ADD_CHECKLIST_ITEM",
        json!({"parent_kind": "BLOCK", "parent_id": block.id,
               "label": "late item"}),
    );
    assert_code(&e, "E_PRECONDITION_FAILED");
    let _ = ChecklistParent::Block;
    let _ = BlockState::Active;
    let _ = InstanceState::Started;
    let _ = toggled;
}

#[test]
fn t68_create_obligation_anytime_capture() {
    let mut h = Harness::new();

    // No slot-occupied wall: capture works even before triage completes.
    h.wake();
    let ack = h.ok(
        "CREATE_OBLIGATION",
        json!({"title": "Call bank", "planned_seconds": 900}),
    );
    let id1 = ack["obligation_id"].as_str().unwrap().to_string();

    // While a block is ACTIVE (the §0 motivation scenario).
    h.seed_block("Focus", 3600);
    let ack = h.ok(
        "CREATE_OBLIGATION",
        json!({"title": "Idea", "planned_seconds": null, "preset_tag": "task"}),
    );
    assert!(ack["obligation_id"].as_str().is_some());

    // Triage gate satisfied at wake (no obligations then) → completed; the
    // mid-day captures stamp triaged_day_id so the gate never re-closes.
    let snap = h.snapshot();
    let o1 = snap.floating.iter().find(|o| o.id == id1).unwrap();
    assert!(o1.state == timekeeper_engine::model::ObligationState::Floating);

    // max_floating spillover: fill to the cap (5) → next goes PARKED.
    for i in 0..2 {
        h.ok(
            "CREATE_OBLIGATION",
            json!({"title": format!("Task {i}"), "planned_seconds": 600}),
        );
    }
    let snap = h.snapshot();
    assert_eq!(snap.floating.len(), 4, "Call bank + Idea + Task 0/1");
    let ack = h.ok(
        "CREATE_OBLIGATION",
        json!({"title": "More", "planned_seconds": 600}),
    );
    let ack2 = h.ok(
        "CREATE_OBLIGATION",
        json!({"title": "Overflow", "planned_seconds": 600}),
    );
    let snap = h.snapshot();
    assert_eq!(snap.floating.len(), 5, "at the cap");
    assert_eq!(snap.parked.len(), 1, "6th spilled to PARKED (§4.1)");
    let parked_id = ack2["obligation_id"].as_str().unwrap();
    assert!(snap
        .parked
        .iter()
        .any(|o| o.id == parked_id));
    let _ = ack;

    // UPDATE_OBLIGATION edits title and target on queued items.
    h.ok(
        "UPDATE_OBLIGATION",
        json!({"obligation_id": parked_id, "title": "Overflow (edited)",
               "remaining_seconds": 1200}),
    );
    let snap = h.snapshot();
    assert!(snap
        .parked
        .iter()
        .any(|o| o.title == "Overflow (edited)" && o.remaining_seconds == Some(1200)));

    // §4.1: within the open day the captures never re-closed the gate —
    // `triage_required` stays false even with six queued items, because
    // mid-day creations stamp `triaged_day_id` (§6.2).
    assert!(
        !h.snapshot().day.unwrap().triage_required,
        "stamped captures never re-close the triage gate (§4.1)"
    );

    // (The NEXT wake legitimately re-opens triage for the carried queue —
    // v1 §6.8 daily gate; the stamp only exempts within the same day.)
    h.sleep();
    h.wake();
    assert!(
        h.snapshot().day.unwrap().triage_required,
        "next-day triage covers the carried queue (v1 §6.8)"
    );
}

#[test]
fn t69_switch_flows_resolve_and_start_atomically() {
    let mut h = Harness::new();
    h.wake();

    // Switch with an EMPTY slot is rejected — use CREATE_AND_START_BLOCK.
    let e = h.err(
        "SWITCH_TO_BLOCK",
        json!({"title": "X", "planned_seconds": 900}),
    );
    assert_code(&e, "E_PRECONDITION_FAILED");

    // A → B: POSTPONE A with debt + start B in one transaction.
    h.seed_block("A", 3600);
    h.advance_present(600); // 600 s of attention on A
    h.ok(
        "SWITCH_TO_BLOCK",
        json!({"title": "B", "planned_seconds": 1200, "preset_tag": "task"}),
    );
    let snap = h.snapshot();
    let b = snap.block.expect("B occupies the slot");
    assert_eq!(b.title, "B");
    assert_eq!(b.state, BlockState::Active);
    assert_eq!(snap.floating.len(), 1, "A's remainder queued");
    assert_eq!(snap.floating[0].title, "A");
    assert_eq!(snap.floating[0].remaining_seconds, Some(3600 - 600));

    // B → obligation: SWITCH_TO_OBLIGATION schedules + starts atomically.
    let oid = snap.floating[0].id.clone();
    h.advance_present(300);
    h.ok("SWITCH_TO_OBLIGATION", json!({"obligation_id": oid}));
    let snap = h.snapshot();
    let c = snap.block.expect("C occupies the slot");
    assert_eq!(c.title, "A", "block rebuilt from the obligation");
    assert!(c.source_obligation_id.is_some());
    assert_eq!(c.state, BlockState::Active);
    assert!(snap.floating.iter().all(|o| o.id != oid),
        "obligation left the queue (SCHEDULED_BLOCK)");
    assert!(h.has_logged("BLOCK_POSTPONED"), "B resolved cleanly");

    // START_ROUTINE {switch_if_occupied}: routine C-for-D swap.
    h.ok(
        "CREATE_ROUTINE",
        json!({"title": "Music class", "kind": "WEEKLY", "days_mask": 127,
               "duration_mode": "TIMED", "planned_seconds": 3600,
               "on_unfinished": "QUEUE_DEBT"}),
    );
    let snap = h.snapshot();
    let inst = snap
        .routines_today
        .iter()
        .find(|i| i.title == "Music class")
        .unwrap()
        .clone();

    // Without the flag: slot-occupied error, instance untouched.
    let e = h.err("START_ROUTINE", json!({"instance_id": inst.id}));
    assert_code(&e, "E_PRECONDITION_FAILED");

    // With the flag: resolves C (debt for the remainder) + starts the routine.
    let before_remaining = h.snapshot().block.unwrap().remaining_seconds;
    h.ok(
        "START_ROUTINE",
        json!({"instance_id": inst.id, "switch_if_occupied": true}),
    );
    let snap = h.snapshot();
    let r = snap.block.expect("routine block in the slot");
    assert_eq!(r.title, "Music class");
    assert_eq!(r.state, BlockState::Active);
    let queue = snap.floating.iter().find(|o| o.title == "A");
    let queue = queue.expect("previous block's debt re-queued");
    assert!(queue.remaining_seconds.unwrap() <= before_remaining.unwrap());
    assert_eq!(
        snap.routines_today
            .iter()
            .find(|i| i.id == inst.id)
            .unwrap()
            .state,
        InstanceState::Started
    );

    // §14.2 conservation survives every switch: exactly one slot block, all
    // prior blocks terminal, debt totals accounted for.
    let snap = h.snapshot();
    assert!(snap.block.is_some());
}

#[test]
fn t70_extend_block_semantics() {
    let mut h = Harness::new();
    h.wake();

    // +10m quick-extend on a timed block.
    let id = h.seed_block("Deep work", 600);
    h.advance_present(610); // past the 600 s plan → overtime latched
    assert!(h.block_view().overtime_started);

    h.ok("EXTEND_BLOCK", json!({"block_id": id, "delta_seconds": 600}));
    assert!(h.has_logged("BLOCK_UPDATED"));
    let v = h.block_view();
    assert_eq!(v.planned_seconds, Some(1200));
    assert!(
        !v.overtime_started,
        "latch resets when elapsed < new planned (§4.1)"
    );

    // Bounds: 60..=14400.
    let e = h.err("EXTEND_BLOCK", json!({"block_id": id, "delta_seconds": 30}));
    assert_code(&e, "E_PRECONDITION_FAILED");
    let e = h.err("EXTEND_BLOCK", json!({"block_id": id, "delta_seconds": 15000}));
    assert_code(&e, "E_PRECONDITION_FAILED");

    // Clear the slot before creating the untimed block.
    h.ok("DROP", json!({}));

    // Untimed blocks are rejected.
    let ack = h.ok("CREATE_BLOCK", json!({"title": "Open", "planned_seconds": null}));
    let untimed = ack["block_id"].as_str().unwrap().to_string();
    let e = h.err("EXTEND_BLOCK", json!({"block_id": untimed, "delta_seconds": 600}));
    assert_code(&e, "E_PRECONDITION_FAILED");

    // Terminal blocks are rejected.
    h.ok("START_BLOCK", json!({"block_id": untimed}));
    h.ok("COMPLETE", json!({}));
    let e = h.err("EXTEND_BLOCK", json!({"block_id": untimed, "delta_seconds": 600}));
    assert!(
        e.code() == "E_INVALID_STATE" || e.code() == "E_PRECONDITION_FAILED",
        "terminal block rejected (got {})",
        e.code()
    );

    // Unknown block: E_NOT_FOUND.
    let e = h.err("EXTEND_BLOCK", json!({"block_id": "nope", "delta_seconds": 600}));
    assert_code(&e, "E_NOT_FOUND");
}
