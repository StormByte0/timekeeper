//! v2 acceptance tests T62–T65 — untimed blocks, SKIP_CLEAN, alerts
//! (TK-DESIGN-002 §2, §5.4 table).

mod common;

use common::{assert_code, Harness};
use serde_json::json;
use timekeeper_engine::model::OnUnfinished;

#[test]
fn t62_untimed_block_flow() {
    let mut h = Harness::new();

    // Untimed create: planned_seconds null (§2.1); ≥60 still enforced when
    // a value IS provided.
    let e = h.err(
        "CREATE_BLOCK",
        json!({"title": "bad", "planned_seconds": 30}),
    );
    assert_code(&e, "E_PRECONDITION_FAILED");

    h.wake();
    let ack = h.ok("CREATE_BLOCK", json!({"title": "Deep work", "planned_seconds": null}));
    let id = ack["block_id"].as_str().unwrap().to_string();
    h.ok("START_BLOCK", json!({"block_id": id}));

    // Counts up at 1 Hz; pings identical to timed blocks (§2.1).
    h.advance_present(1500); // default ping interval
    assert!(h.block_view().ping_outstanding, "pings run normally");
    assert!(h.elapsed_live() >= 1500);

    // NEVER emits OVERTIME_STARTED: no planned target exists.
    h.ok("STILL_ON_IT", json!({}));
    h.advance_present(3000);
    assert!(!h.has_logged("OVERTIME_STARTED"), "no target → no overtime");

    // View hides remaining: null planned & remaining (§2.1 UI contract).
    let v = h.block_view();
    assert_eq!(v.planned_seconds, None);
    assert_eq!(v.remaining_seconds, None);

    // POSTPONE → untimed FLOATING obligation; min_chunk never drops it (§2.1).
    h.ok("POSTPONE", json!({}));
    let snap = h.snapshot();
    assert_eq!(snap.floating.len(), 1);
    assert_eq!(snap.floating[0].remaining_seconds, None, "untimed debt");
    assert!(h.has_logged("BLOCK_POSTPONED"));

    // SHRINK on an untimed obligation is rejected (§2.1) — assigning a
    // target goes via UPDATE_OBLIGATION.
    let oid = snap.floating[0].id.clone();
    let e = h.err("SHRINK_OBLIGATION", json!({"obligation_id": oid, "seconds": 600}));
    assert_code(&e, "E_PRECONDITION_FAILED");
    // …and UPDATE_OBLIGATION can assign one (R9 note 9).
    h.ok(
        "UPDATE_OBLIGATION",
        json!({"obligation_id": oid, "remaining_seconds": 1800}),
    );
    assert_eq!(h.snapshot().floating[0].remaining_seconds, Some(1800));

    // CREATE_OBLIGATION can also capture untimed queue items directly.
    h.ok("CREATE_OBLIGATION", json!({"title": "Read later", "planned_seconds": null}));
    let snap = h.snapshot();
    assert_eq!(snap.floating.len(), 2);
    assert!(snap
        .floating
        .iter()
        .any(|o| o.remaining_seconds.is_none()));
}

#[test]
fn t63_skip_clean_never_queues_debt() {
    let mut h = Harness::new();
    h.wake();

    // Leisure preset shape: OPEN_ENDED + SKIP_CLEAN.
    h.ok(
        "CREATE_AND_START_BLOCK",
        json!({"title": "Gaming", "planned_seconds": null,
               "on_unfinished": "SKIP_CLEAN", "preset_tag": "leisure"}),
    );
    assert_eq!(h.block_view().on_unfinished, OnUnfinished::SkipClean);

    // POSTPONE: honest POSTPONED state, zero debt.
    h.advance_present(600);
    h.ok("POSTPONE", json!({}));
    assert!(h.has_logged("BLOCK_POSTPONED"));
    let snap = h.snapshot();
    assert_eq!(snap.floating.len() + snap.parked.len(), 0, "no debt (§2.3)");

    // Switch away from a SKIP_CLEAN block: never queues the current one.
    h.ok(
        "CREATE_AND_START_BLOCK",
        json!({"title": "B", "planned_seconds": 900,
               "on_unfinished": "SKIP_CLEAN"}),
    );
    h.advance_present(300);
    h.ok(
        "SWITCH_TO_BLOCK",
        json!({"title": "C", "planned_seconds": 900,
               "on_unfinished": "SKIP_CLEAN"}),
    );
    let snap = h.snapshot();
    assert_eq!(snap.floating.len() + snap.parked.len(), 0,
        "switch resolved B without debt");
    assert!(snap.block.is_some());

    // SLEEP with an active SKIP_CLEAN block: still zero debt.
    h.advance_present(120);
    h.sleep();
    let snap = h.snapshot();
    assert_eq!(snap.floating.len() + snap.parked.len(), 0);
    h.wake();
    assert!(!h.snapshot().day.unwrap().triage_required,
        "SKIP_CLEAN never enters triage");

    // DROP on a SKIP_CLEAN block (v1 DROP never queues — regression guard).
    h.ok(
        "CREATE_AND_START_BLOCK",
        json!({"title": "D", "planned_seconds": 900,
               "on_unfinished": "SKIP_CLEAN"}),
    );
    h.ok("DROP", json!({}));
    assert_eq!(h.snapshot().floating.len(), 0);
}

#[test]
fn t64_multiple_alerts_fire_independently() {
    let mut h = Harness::new();

    // ---- Segment A: independence + no stacking + re-arm semantics --------
    h.wake();
    h.ok("CREATE_ALERT", json!({"label": "Drink water", "interval_seconds": 2700}));
    h.ok("CREATE_ALERT", json!({"label": "Check phone", "interval_seconds": 1200}));

    // Both fire independently of the block state (no block at all here).
    h.advance_present(1200); // phone due
    assert_eq!(h.logged_count("ALERT_DUE"), 1);
    h.advance_present(1500); // 2700 total: water due too
    assert_eq!(h.logged_count("ALERT_DUE"), 2);

    // Missed intervals never stack: pending_since suppresses re-emission.
    h.advance_present(3600);
    assert_eq!(h.logged_count("ALERT_DUE"), 2, "no stacking (§2.2)");

    // ACK re-arms instead of closing; update/delete are the only stops.
    let snap = h.snapshot();
    let phone = snap
        .alerts
        .iter()
        .find(|a| a.label == "Check phone")
        .unwrap()
        .clone();
    assert!(phone.pending_since.is_some());
    h.ok("ACK_ALERT", json!({"alert_id": phone.id}));
    assert!(h.has_logged("ALERT_ACKED"));
    let snap = h.snapshot();
    let phone = snap
        .alerts
        .iter()
        .find(|a| a.label == "Check phone")
        .unwrap()
        .clone();
    assert!(phone.pending_since.is_none(), "notice cleared");
    assert!(phone.next_due_at.is_some(), "re-armed (never closes)");
    h.ok("UPDATE_ALERT", json!({"alert_id": phone.id, "enabled": false}));
    assert_eq!(
        h.snapshot()
            .alerts
            .iter()
            .find(|a| a.id == phone.id)
            .unwrap()
            .pending_since,
        None,
        "disable clears a stale pending notice (R9 note 5)"
    );
    h.ok("DELETE_ALERT", json!({"alert_id": phone.id}));
    assert!(h.has_logged("ALERT_DELETED"));
    // Ack the water notice too so only clean state remains for segment B.
    let water = h
        .snapshot()
        .alerts
        .iter()
        .find(|a| a.label == "Drink water")
        .unwrap()
        .clone();
    h.ok("ACK_ALERT", json!({"alert_id": water.id}));

    // ---- Segment B: held while ping_outstanding, released when it clears --
    // Block: interval 1500, prewarn 0 → ping outstanding [t+1500, t+2400]
    // (re-emits at +300 ×2, auto-snooze at t+2400). Nudge due at t+1800 —
    // inside the outstanding window.
    h.start_block("focus", 3600, 1500, 0);
    h.ok("CREATE_ALERT", json!({"label": "Nudge", "interval_seconds": 1800}));
    h.advance_present(1800); // t+1800: ping outstanding, nudge due → held
    assert_eq!(
        h.logged_count("ALERT_DUE"),
        2,
        "held while ping_outstanding"
    );
    h.advance_present(700); // t+2500: auto-snooze cleared the ping at t+2400
    assert_eq!(h.logged_count("ALERT_DUE"), 3, "fires once the ping clears");

    // Close the block so later segments run ping-free.
    h.ok("COMPLETE", json!({}));

    // ---- Segment C: cross-midnight active window (§2.2) -------------------
    // Local time is now ≈ test_epoch (22:13) + 4800 s ≈ 23:33 — inside the
    // wrapping 23:00–01:00 window; a 60 s nudge fires.
    let ack = h.ok(
        "CREATE_ALERT",
        json!({"label": "Night check", "interval_seconds": 60,
               "active_start_local": "23:00", "active_end_local": "01:00"}),
    );
    let night = ack["alert_id"].as_str().unwrap().to_string();
    h.advance_present(60);
    let fired = h
        .snapshot()
        .alerts
        .iter()
        .find(|a| a.id == night)
        .unwrap()
        .pending_since
        .is_some();
    assert!(fired, "cross-midnight window active at ≈23:34");

    // ---- Segment D: held outside a normal (non-wrapping) window -----------
    let ack = h.ok(
        "CREATE_ALERT",
        json!({"label": "Morning", "interval_seconds": 60,
               "active_start_local": "05:00", "active_end_local": "23:00"}),
    );
    let morning = ack["alert_id"].as_str().unwrap().to_string();
    // Local ≈ 23:35: outside 05:00–23:00 → held even though its due passed.
    h.advance_present(120);
    let pending = h
        .snapshot()
        .alerts
        .iter()
        .find(|a| a.id == morning)
        .unwrap()
        .pending_since
        .is_some();
    assert!(!pending, "outside the active window → held");
    assert!(h
        .snapshot()
        .alerts
        .iter()
        .find(|a| a.id == morning)
        .unwrap()
        .next_due_at
        .is_some(),
        "…but the overdue due time is retained (fires when the window opens)");

    // Snooze: default 300, range 60..=3600 (§5.2).
    h.ok("SNOOZE_ALERT", json!({"alert_id": night}));
    assert!(h.has_logged("ALERT_SNOOZED"));
    let e = h.err(
        "SNOOZE_ALERT",
        json!({"alert_id": night, "seconds": 10}),
    );
    assert_code(&e, "E_PRECONDITION_FAILED");

    // ---- Segment E: legacy row logs the v1 token (R1) ---------------------
    // Delete every v2 alert so the final advance can only fire the migrated
    // singleton row.
    let snap = h.snapshot();
    for a in snap.alerts.iter().map(|a| a.id.clone()).collect::<Vec<_>>() {
        h.ok("DELETE_ALERT", json!({"alert_id": a}));
    }
    assert_eq!(h.snapshot().alerts.len(), 0);
    let alert_due_before = h.logged_count("ALERT_DUE");
    h.ok(
        "SET_RECURRING_CHECK",
        json!({"enabled": true, "label": "Water", "interval_seconds": 900}),
    );
    h.advance_present(900);
    assert_eq!(h.logged_count("RECURRING_CHECK_DUE"), 1);
    assert_eq!(
        h.logged_count("ALERT_DUE"),
        alert_due_before,
        "legacy row logs the v1 token, never ALERT_DUE"
    );
}

#[test]
fn t65_wake_reanchors_alerts_no_overnight_flood() {
    let mut h = Harness::new();
    h.wake();
    h.ok("CREATE_ALERT", json!({"label": "Stretch", "interval_seconds": 900}));

    // Let it fire once (pending notice outstanding).
    h.advance_present(900);
    assert_eq!(h.logged_count("ALERT_DUE"), 1);
    assert!(h.snapshot().alerts[0].pending_since.is_some());

    // Overnight: SLEEP clears the pending notice; wall advances 8 h with the
    // day closed; WAKE re-anchors to now+interval (T65).
    h.sleep();
    let snap = h.snapshot();
    assert!(snap.alerts[0].pending_since.is_none(), "SLEEP clears pending");
    h.clocks.advance(8 * 3600);
    h.wake();

    // 100 s after WAKE (< interval 900): a stale overnight due would have
    // fired immediately; re-anchoring means it must NOT (T65).
    h.advance_present(100);
    assert_eq!(h.logged_count("ALERT_DUE"), 1, "re-anchored on WAKE");
    let snap = h.snapshot();
    assert!(snap.alerts[0].pending_since.is_none());
    assert!(snap.alerts[0].next_due_at.is_some());

    // Quiet-mode flood prevention (R5): due times passing while quiet never
    // emit a simultaneous flood on unquiet.
    h.set("quiet_mode", json!(true));
    h.advance_present(3600); // due time passes while quiet
    assert_eq!(h.logged_count("ALERT_DUE"), 1, "suppressed in quiet mode");
    h.set("quiet_mode", json!(false));
    h.advance_present(100); // re-anchored at unquiet: nothing fires
    assert_eq!(
        h.logged_count("ALERT_DUE"),
        1,
        "R5: unquiet re-anchors, no flood"
    );

    // And the re-anchored cycle still fires normally afterwards.
    h.advance_present(900);
    assert_eq!(h.logged_count("ALERT_DUE"), 2, "healthy cycle resumes");
}
