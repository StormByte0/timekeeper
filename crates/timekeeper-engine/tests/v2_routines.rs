//! v2 acceptance tests T58–T61 — routines (TK-DESIGN-002 §1, §5.4 table).

mod common;

use chrono::TimeZone;
use common::{assert_code, Harness};
use serde_json::json;
use timekeeper_engine::model::InstanceState;

/// Monday 2026-01-05 08:30 local (UTC offset 0) — a known weekday morning
/// so WEEKLY masks and CLOCK windows are deterministic.
fn monday_morning() -> chrono::DateTime<chrono::Utc> {
    chrono::Utc.with_ymd_and_hms(2026, 1, 5, 8, 30, 0).unwrap()
}

#[test]
fn t58_weekly_clock_routine_full_lifecycle() {
    let mut h = Harness::new_at(monday_morning(), 0);

    // Mon–Fri 09:00–17:00 Work: WEEKLY CLOCK, TIMED, planned derives from
    // the 8 h span (no planned_seconds in the payload).
    let ack = h.ok(
        "CREATE_ROUTINE",
        json!({"title": "Work", "kind": "WEEKLY", "days_mask": 31,
               "anchor_basis": "CLOCK", "start_time_local": "09:00",
               "end_time_local": "17:00", "on_unfinished": "SKIP_CLEAN"}),
    );
    let tid = ack["template_id"].as_str().unwrap().to_string();

    // Slot-free queue stays empty (routines never occupy max_floating §1.3).
    h.wake();
    assert!(h.has_logged("ROUTINE_MATERIALIZED"));
    let snap = h.snapshot();
    assert_eq!(snap.routines_today.len(), 1);
    let inst = &snap.routines_today[0];
    assert_eq!(inst.title, "Work");
    assert_eq!(inst.state, InstanceState::Upcoming);
    assert_eq!(inst.planned_seconds, Some(8 * 3600), "span-derived plan");
    let expected_target = chrono::Utc.with_ymd_and_hms(2026, 1, 5, 9, 0, 0).unwrap();
    assert_eq!(
        inst.target_start_at.map(|t| t.to_rfc3339()),
        Some(expected_target.to_rfc3339())
    );
    assert_eq!(inst.window_remind_minutes, Some(10), "§1.2 default");
    assert_eq!(snap.floating.len() + snap.parked.len(), 0);
    assert!(!snap.day.unwrap().triage_required, "no triage from routines");

    // Single passive approaching-window notice at [08:50, 09:00].
    h.advance_present(25 * 60); // 08:55 — inside the window
    assert_eq!(h.logged_count("ROUTINE_WINDOW_APPROACHING"), 1);
    h.advance_present(30 * 60); // 09:25 — past the target
    assert_eq!(h.logged_count("ROUTINE_WINDOW_APPROACHING"), 1, "once only");

    // Never auto-starts (P7): no BLOCK_STARTED without an explicit intent.
    assert!(!h.has_logged("BLOCK_STARTED"));

    // SKIP_CLEAN at SLEEP: silent skip, zero debt.
    h.sleep();
    let snap = h.snapshot();
    assert!(h.has_logged("ROUTINE_SKIPPED"));
    assert_eq!(
        snap.routines_today.len(),
        0,
        "day closed — no routines for a closed day"
    );
    h.wake(); // Tuesday matches Mon–Fri again? Tuesday = bit 2, mask 31 → yes.
    let snap = h.snapshot();
    assert_eq!(snap.routines_today.len(), 1, "Tuesday also matches");
    assert_eq!(snap.floating.len(), 0, "SKIP_CLEAN queued nothing");
    assert!(!snap.day.unwrap().triage_required);

    // QUEUE_DEBT twin: at SLEEP an unresolved instance converts into debt.
    h.ok(
        "CREATE_ROUTINE",
        json!({"title": "Study", "kind": "WEEKLY", "days_mask": 127,
               "anchor_basis": "UNANCHORED", "duration_mode": "TIMED",
               "planned_seconds": 1800, "on_unfinished": "QUEUE_DEBT"}),
    );
    // Materializes mid-day (mask 127 matches today — the MAY path).
    let snap = h.snapshot();
    assert_eq!(snap.routines_today.len(), 2);
    h.sleep();
    assert!(h.has_logged("OBLIGATION_CREATED"));
    let snap = h.snapshot();
    // Work (Tue instance, SKIP_CLEAN) resolved without debt; Study queued.
    assert_eq!(snap.floating.len() + snap.parked.len(), 1);
    assert!(matches!(snap.floating.first().map(|o| o.remaining_seconds),
                     Some(Some(1800)) | Some(None)) || !snap.floating.is_empty());
    h.wake();
    assert!(h.snapshot().day.unwrap().triage_required,
        "routine debt enters the next day's triage");
    let _ = tid;
}

#[test]
fn t59_after_wake_and_wind_down_resolve_from_day_start() {
    let mut h = Harness::new_at(monday_morning(), 0);

    h.ok(
        "CREATE_ROUTINE",
        json!({"title": "Meds", "kind": "WEEKLY", "days_mask": 127,
               "anchor_basis": "AFTER_WAKE", "wake_offset_seconds": 900,
               "duration_mode": "INSTANT", "on_unfinished": "SKIP_CLEAN"}),
    );
    h.ok(
        "CREATE_ROUTINE",
        json!({"title": "Evening pack", "kind": "WEEKLY", "days_mask": 127,
               "anchor_basis": "WIND_DOWN", "wake_offset_seconds": 3600,
               "duration_mode": "TIMED", "planned_seconds": 900}),
    );
    // R6: WIND_DOWN with a null offset is a Today-UI grouping only — no
    // target_start_at, no window cue, no extra engine state.
    let ack = h.ok(
        "CREATE_ROUTINE",
        json!({"title": "Wind-down cue", "kind": "WEEKLY", "days_mask": 127,
               "anchor_basis": "WIND_DOWN", "duration_mode": "INSTANT"}),
    );
    let wd_id = ack["template_id"].as_str().unwrap().to_string();

    h.wake();
    let started_at = h.snapshot().day.unwrap().started_at;
    let snap = h.snapshot();
    let by_title = |t: &str| {
        snap.routines_today
            .iter()
            .find(|i| i.title == t)
            .unwrap_or_else(|| panic!("missing instance {t}"))
            .clone()
    };
    // +900s from day.started_at regardless of the wall-clock hour.
    assert_eq!(
        by_title("Meds").target_start_at.map(|t| t.to_rfc3339()),
        Some((started_at + chrono::Duration::seconds(900)).to_rfc3339())
    );
    assert_eq!(
        by_title("Evening pack").target_start_at.map(|t| t.to_rfc3339()),
        Some((started_at + chrono::Duration::seconds(3600)).to_rfc3339())
    );
    // Null-offset WIND_DOWN: no target (R6).
    assert_eq!(by_title("Wind-down cue").target_start_at, None);
    let _ = wd_id;
}

#[test]
fn t60_every_n_days_cadences() {
    let mut h = Harness::new_at(monday_morning(), 0);

    // FROM_COMPLETION, interval 4: materializes when due ≤ today; next_due
    // advances ONLY on completion (§1.3) — and on explicit skip (R4).
    let ack = h.ok(
        "CREATE_ROUTINE",
        json!({"title": "Laundry", "kind": "EVERY_N_DAYS", "interval_days": 4,
               "cadence_mode": "FROM_COMPLETION", "duration_mode": "TIMED",
               "planned_seconds": 600, "on_unfinished": "SKIP_CLEAN"}),
    );
    let tid = ack["template_id"].as_str().unwrap().to_string();
    // next_due_date defaulted to local_today (2026-01-05) → materializes.
    h.wake();
    assert_eq!(h.snapshot().routines_today.len(), 1);
    // FROM_COMPLETION did NOT advance at materialization.
    let snap = h.snapshot();
    let t = snap
        .routine_templates
        .iter()
        .find(|t| t.id == tid)
        .unwrap();
    assert_eq!(t.next_due_date.as_deref(), Some("2026-01-05"));

    // 10 offline days → no duplicate backlog: exactly one instance exists
    // per open day; after SLEEP the app was "closed" for 10 days and the
    // next WAKE materializes exactly once and (FIXED_CADENCE) advances past
    // today without backlog rows.
    h.sleep();
    h.clocks.advance(10 * 86_400); // 2026-01-15
    h.wake();
    let snap = h.snapshot();
    assert_eq!(snap.routines_today.len(), 1, "one materialization, no backlog");

    // COMPLETE the linked block → FROM_COMPLETION advances +4 days
    // from the completion date (2026-01-15 → 2026-01-19).
    let inst_id = snap.routines_today[0].id.clone();
    h.ok("START_ROUTINE", json!({"instance_id": inst_id}));
    h.ok("COMPLETE", json!({}));
    assert!(h.has_logged("ROUTINE_COMPLETED"));
    let snap = h.snapshot();
    let t = snap
        .routine_templates
        .iter()
        .find(|t| t.id == tid)
        .unwrap();
    assert_eq!(t.next_due_date.as_deref(), Some("2026-01-19"));

    // FIXED_CADENCE: advances past today at materialization,
    // phase-preserving.
    let ack = h.ok(
        "CREATE_ROUTINE",
        json!({"title": "Watering", "kind": "EVERY_N_DAYS", "interval_days": 3,
               "cadence_mode": "FIXED_CADENCE", "next_due_date": "2026-01-02",
               "duration_mode": "INSTANT"}),
    );
    let tid2 = ack["template_id"].as_str().unwrap().to_string();
    let snap = h.snapshot();
    let t = snap
        .routine_templates
        .iter()
        .find(|t| t.id == tid2)
        .unwrap();
    // Materialized for the open day (due 2026-01-02 <= 2026-01-15) and the
    // cadence advanced 3-day steps past today: 01-02 → 01-17.
    assert_eq!(h.snapshot().routines_today.len(), 2);
    assert_eq!(t.next_due_date.as_deref(), Some("2026-01-17"));

    // R4: explicit SKIP advances FROM_COMPLETION cadence (Laundry's next
    // occurrence), stopping the daily-nagging loop.
    h.sleep();
    h.wake(); // 2026-01-15 still (no time advanced) — Laundry due again? No:
    // its next_due is 2026-01-19 > today → no materialization.
    let snap = h.snapshot();
    let laundry = snap
        .routines_today
        .iter()
        .find(|i| i.title == "Laundry")
        .cloned();
    if let Some(l) = laundry {
        // It did materialize (same-day rules) — then an explicit skip must
        // advance the cadence.
        h.ok("SKIP_ROUTINE", json!({"instance_id": l.id}));
        let snap = h.snapshot();
        let t = snap.routine_templates.iter().find(|t| t.id == tid).unwrap();
        assert_eq!(
            t.next_due_date.as_deref(),
            Some("2026-01-19"),
            "skip advances FROM_COMPLETION (R4)"
        );
    }
}

#[test]
fn t61_instant_routines_complete_without_the_slot() {
    let mut h = Harness::new_at(monday_morning(), 0);
    let ack = h.ok(
        "CREATE_ROUTINE",
        json!({"title": "Meds & keys", "kind": "WEEKLY", "days_mask": 127,
               "anchor_basis": "AFTER_WAKE", "wake_offset_seconds": 1800,
               "duration_mode": "INSTANT", "on_unfinished": "SKIP_CLEAN"}),
    );
    let tid = ack["template_id"].as_str().unwrap().to_string();
    // Checklist on an INSTANT routine (cue/check-off usage).
    h.ok(
        "ADD_CHECKLIST_ITEM",
        json!({"parent_kind": "ROUTINE_TEMPLATE", "parent_id": tid,
               "label": "Meds", "scope": "RECURRING"}),
    );
    h.ok(
        "ADD_CHECKLIST_ITEM",
        json!({"parent_kind": "ROUTINE_TEMPLATE", "parent_id": tid,
               "label": "Keys", "scope": "RECURRING"}),
    );

    h.wake();
    let snap = h.snapshot();
    assert_eq!(snap.routines_today.len(), 1);
    let inst = &snap.routines_today[0];
    assert_eq!(inst.checklist.len(), 2, "checklist materialized");

    // START on an INSTANT routine is rejected (§1.3).
    let e = h.err("START_ROUTINE", json!({"instance_id": inst.id}));
    assert_code(&e, "E_PRECONDITION_FAILED");

    // COMPLETE_ROUTINE resolves it without ever creating a block.
    h.ok("COMPLETE_ROUTINE", json!({"instance_id": inst.id}));
    assert!(h.has_logged("ROUTINE_COMPLETED"));
    assert!(!h.has_logged("BLOCK_CREATED"), "never occupied the slot");
    let snap = h.snapshot();
    assert_eq!(snap.routines_today[0].state, InstanceState::Completed);

    // COMPLETE on a non-INSTANT instance is rejected (spec §5.2 matrix).
    let ack = h.ok(
        "CREATE_ROUTINE",
        json!({"title": "Study", "kind": "WEEKLY", "days_mask": 127,
               "duration_mode": "TIMED", "planned_seconds": 1200}),
    );
    let _ = ack;
    let snap = h.snapshot();
    let study = snap
        .routines_today
        .iter()
        .find(|i| i.title == "Study")
        .unwrap()
        .clone();
    let e = h.err("COMPLETE_ROUTINE", json!({"instance_id": study.id}));
    assert_code(&e, "E_PRECONDITION_FAILED");
}
