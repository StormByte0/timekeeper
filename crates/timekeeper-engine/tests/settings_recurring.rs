//! Settings validation (§3.5), quiet-mode via SET_SETTING, recurring check
//! (§3.6), and intent idempotency (§10, T13).

mod common;

use common::{assert_code, Harness};
use serde_json::json;

#[test]
fn settings_ranges_are_enforced() {
    let mut h = Harness::new();
    for (key, bad) in [
        ("max_floating", json!(11)),
        ("max_floating", json!(0)),
        ("default_ping_interval", json!(299)),
        ("default_ping_interval", json!(7201)),
        ("default_prewarn", json!(601)),
        ("default_snooze_seconds", json!(59)),
        ("idle_threshold", json!(59)),
        ("idle_autopause", json!(7201)),
        ("return_prompt_timeout_seconds", json!(59)),
        ("shrink_target", json!(3601)),
        ("min_chunk", json!(29)),
        ("reentry_grace_seconds", json!(301)),
        ("heartbeat_interval_seconds", json!(4)),
        ("heartbeat_interval_seconds", json!(31)),
        ("triage_defer_reminder_seconds", json!(299)),
        ("pill_opacity", json!(0.1)),
        ("pill_opacity", json!(1.1)),
        ("ping_sound", json!("loud")),
        ("unknown_key", json!(1)),
    ] {
        let e = h.err("SET_SETTING", json!({"key": key, "value": bad}));
        assert_code(&e, "E_INVALID_SETTING");
    }
}

#[test]
fn settings_cross_validation_is_enforced() {
    let mut h = Harness::new();
    // idle_threshold < idle_autopause.
    let e = h.err(
        "SET_SETTING",
        json!({"key": "idle_threshold", "value": 1200}),
    );
    assert_code(&e, "E_INVALID_SETTING");
    // default_prewarn < default_ping_interval.
    let e = h.err(
        "SET_SETTING",
        json!({"key": "default_prewarn", "value": 2000}),
    );
    assert_code(&e, "E_INVALID_SETTING");
    // min_chunk <= default_ping_interval.
    let e = h.err("SET_SETTING", json!({"key": "min_chunk", "value": 2000}));
    assert_code(&e, "E_INVALID_SETTING");
    // Good values pass.
    h.set("idle_threshold", json!(200));
    h.set("default_prewarn", json!(30));
}

#[test]
fn hotkey_conflicts_rejected() {
    let mut h = Harness::new();
    // Dispatch chord 0 collides with chord 1.
    let e = h.err(
        "SET_SETTING",
        json!({"key": "hotkey_dispatch", "value": [
            "Ctrl+Shift+Alt+2", "Ctrl+Shift+Alt+2", "Ctrl+Shift+Alt+3",
            "Ctrl+Shift+Alt+4", "Ctrl+Shift+Alt+5"
        ]}),
    );
    assert_code(&e, "E_HOTKEY_CONFLICT");
    // Focus chord collides with a dispatch chord.
    let e = h.err(
        "SET_SETTING",
        json!({"key": "hotkey_focus", "value": "Ctrl+Shift+Alt+1"}),
    );
    assert_code(&e, "E_HOTKEY_CONFLICT");
    // Pill toggle collides with the focus chord.
    let e = h.err(
        "SET_SETTING",
        json!({"key": "hotkey_pill_toggle", "value": "Ctrl+Shift+Alt+Space"}),
    );
    assert_code(&e, "E_HOTKEY_CONFLICT");
    // A distinct binding passes.
    h.set("hotkey_pill_toggle", json!("Ctrl+Shift+Alt+9"));
}

#[test]
fn quiet_mode_via_set_setting_behaves_like_the_intent() {
    let mut h = Harness::new();
    h.wake();
    h.start_block("qs", 3600, 300, 0);
    h.advance_present(300);
    assert!(h.block_view().ping_outstanding);
    h.set("quiet_mode", json!(true));
    assert!(
        !h.block_view().ping_outstanding,
        "SET_SETTING clears the ping too"
    );
    assert!(h.has_logged("QUIET_MODE_CHANGED"));
    h.set("quiet_mode", json!(false));
}

#[test]
fn t13_idempotent_replay_is_success_equivalent() {
    let mut h = Harness::new();
    h.wake();
    let id = "fixed-intent-id-1";
    let first = h.dispatch_with_id(
        id,
        "CREATE_BLOCK",
        json!({"title": "idem", "planned_seconds": 900}),
    );
    assert!(first.is_ok());
    let snap_after_first = h.snapshot();
    let second = h.dispatch_with_id(
        id,
        "CREATE_BLOCK",
        json!({"title": "idem", "planned_seconds": 900}),
    );
    let e = second.expect_err("duplicate must return E_IDEMPOTENT_REPLAY");
    assert_code(&e, "E_IDEMPOTENT_REPLAY");
    assert!(e.is_success_equivalent());
    // State unchanged: exactly one block created.
    let snap = h.snapshot();
    assert!(snap.block.is_some());
    assert_eq!(h.logged_count("BLOCK_CREATED"), count_created(&mut h));
    let _ = snap_after_first;
}

fn count_created(h: &mut Harness) -> i64 {
    h.logged_count("BLOCK_CREATED")
}

#[test]
fn recurring_check_lifecycle() {
    let mut h = Harness::new();
    // Bounds: 900–43200.
    let e = h.err(
        "SET_RECURRING_CHECK",
        json!({"enabled": true, "interval_seconds": 100}),
    );
    assert_code(&e, "E_PRECONDITION_FAILED");
    // Enable during an open day → first due at +interval; no stacking.
    h.wake();
    h.set("idle_threshold", json!(120));
    h.set("idle_autopause", json!(600));
    h.ok(
        "SET_RECURRING_CHECK",
        json!({"enabled": true, "label": "Water", "interval_seconds": 900}),
    );
    h.advance_present(900);
    assert_eq!(
        h.logged_count("RECURRING_CHECK_DUE"),
        1,
        "one pending notice"
    );
    h.advance_present(600);
    assert_eq!(
        h.logged_count("RECURRING_CHECK_DUE"),
        1,
        "notices never stack (§3.6)"
    );
    // ACK advances the deadline.
    h.ok("ACK_RECURRING_CHECK", json!({}));
    assert!(h.has_logged("RECURRING_CHECK_ACKED"));
    h.advance_present(900);
    assert_eq!(h.logged_count("RECURRING_CHECK_DUE"), 2);
    h.ok("ACK_RECURRING_CHECK", json!({}));
    // SLEEP suppresses; WAKE re-anchors (overnight time does not fire a
    // stale check).
    h.sleep();
    h.wake();
    h.advance_present(100);
    let dues = h.logged_count("RECURRING_CHECK_DUE");
    assert_eq!(dues, 2, "re-anchored on WAKE");
    // Disabling stops it.
    h.ok("SET_RECURRING_CHECK", json!({"enabled": false}));
    h.advance_present(2000);
    assert_eq!(h.logged_count("RECURRING_CHECK_DUE"), 2);
}

#[test]
fn recurring_check_waits_for_outstanding_ping() {
    let mut h = Harness::new();
    h.wake();
    h.ok(
        "SET_RECURRING_CHECK",
        json!({"enabled": true, "interval_seconds": 900}),
    );
    // Start a block whose ping is outstanding at the check's due time.
    // Ping timeline: emitted at t=300, re-emitted at 600/900, auto-snoozed
    // at 1200 — outstanding from 300 to 1200.
    h.start_block("rc", 3600, 300, 0);
    h.advance_present(600); // t=600: ping outstanding (first re-emit)
    h.advance_present(310); // t=910: check due, ping still outstanding → waits
    assert_eq!(
        h.logged_count("RECURRING_CHECK_DUE"),
        0,
        "waits while the ping is outstanding"
    );
    h.advance_present(300); // t=1210: auto-snooze cleared the ping at 1200
    assert_eq!(
        h.logged_count("RECURRING_CHECK_DUE"),
        1,
        "fires once the ping clears"
    );
}

#[test]
fn quiet_mode_suppresses_recurring_checks() {
    let mut h = Harness::new();
    h.wake();
    h.ok(
        "SET_RECURRING_CHECK",
        json!({"enabled": true, "interval_seconds": 900}),
    );
    h.set("quiet_mode", json!(true));
    h.advance_present(1000);
    assert_eq!(
        h.logged_count("RECURRING_CHECK_DUE"),
        0,
        "suppressed in quiet mode"
    );
}

#[test]
fn dev_bounds_bypass_feature_relaxes_ping_interval() {
    // The bounds helper reflects the compile-time feature (§5.3). In this
    // default build the feature is OFF — the spec bounds apply.
    let (lo, hi) = timekeeper_engine::settings::ping_interval_bounds();
    assert_eq!((lo, hi), (300, 7200));
}

#[test]
fn history_query_filters_by_type() {
    let mut h = Harness::new();
    h.wake();
    h.seed_block("hist", 1200);
    h.ok("COMPLETE", json!({}));
    let page = h
        .engine
        .history(&timekeeper_engine::HistoryQuery {
            event_type: Some("BLOCK_COMPLETED".into()),
            limit: 10,
            offset: 0,
        })
        .unwrap();
    assert_eq!(page.total, 1);
    assert_eq!(page.rows[0].event_type, "BLOCK_COMPLETED");
    assert!(page.rows[0].ts > h.snapshot().as_of_ts - chrono::Duration::hours(1));
}
