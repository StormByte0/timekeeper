//! Idle detection + return prompts — §8, §4.2 idle rows, ADR-013/031;
//! tests T1, T2, T3, T15, T25, T27, T30, T35, T36, T37, T38, T41, T46, T49,
//! T50, T53, T55, T56.

mod common;

use common::Harness;
use serde_json::json;
use timekeeper_engine::model::BlockState;

/// T1: idle from t=0 to ~301 s → PENDING_REENTRY, elapsed rolled back to 0;
/// return at t=600 → prompt offers `Count idle as active`; CLAIM_IDLE sets
/// total elapsed = 600 (no double-count).
#[test]
fn t1_idle_rollback_claim_no_double_count() {
    let mut h = Harness::new();
    h.wake();
    h.start_block("t1", 3600, 1500, 0);
    h.advance_absent(305); // ≥ threshold → IDLE_DETECTED
    let v = h.block_view();
    assert_eq!(v.state, BlockState::PendingReentry);
    assert_eq!(h.elapsed_live(), 0, "pre-threshold idle rolled back to 0");
    // Still absent to t=600, then return with minimal presence.
    h.advance_absent(295);
    let _ = h.events();
    h.clocks.advance(1);
    h.last_input = h.clocks.uptime();
    h.tick_observed(0); // one present second composes the prompt
    let v = h.block_view();
    assert!(v.return_prompt_pending);
    assert!(
        v.can_claim_idle,
        "claim window is [idle_threshold, idle_autopause]"
    );
    h.ok("CLAIM_IDLE", json!({}));
    let v = h.block_view();
    assert_eq!(v.state, BlockState::Active);
    // Span ~600 credited exactly ONCE (presence adds ≤ 1 s; a double-count
    // would show ~1200).
    assert!(
        (598..=612).contains(&v.elapsed_live),
        "span credited exactly once, got {}",
        v.elapsed_live
    );
}

/// T2: idle to 901 s → auto-PAUSED; return at 1200 → prompt does NOT offer
/// `Count idle as active`.
#[test]
fn t2_past_autopause_no_claim() {
    let mut h = Harness::new();
    h.wake();
    h.start_block("t2", 3600, 1500, 0);
    h.advance_absent(910);
    let v = h.block_view();
    assert_eq!(v.state, BlockState::Paused);
    assert!(v.auto_paused);
    assert!(h.has_logged("AUTO_PAUSED"));
    h.advance_absent(290);
    h.advance_present(5);
    let v = h.block_view();
    assert!(v.return_prompt_pending);
    assert!(!v.can_claim_idle, "no claim past idle_autopause (T2)");
}

/// T3: idle to 600 s → return → prompt shows `idle_span = 600`, not 0.
#[test]
fn t3_prompt_span_is_recorded_at_return() {
    let mut h = Harness::new();
    h.wake();
    h.start_block("t3", 3600, 1500, 0);
    h.advance_absent(600);
    let _ = h.events();
    h.clocks.advance(1);
    h.last_input = h.clocks.uptime();
    h.tick_observed(0);
    let evs = h.events();
    let prompted = evs
        .iter()
        .find(|e| e.name == "IDLE_RETURN_PROMPTED")
        .expect("prompt event");
    let span = prompted.payload["span_seconds"].as_i64().unwrap();
    assert!(
        (595..=610).contains(&span),
        "span should be ~600, got {span}"
    );
}

/// T15: idle 300 → PENDING_REENTRY; continue idle to 900 → PAUSED
/// auto_paused; return at 1000 → prompt shows span, no claim; CLAIM_IDLE →
/// E_IDLE_NOT_CLAIMABLE.
#[test]
fn t15_continuous_idle_to_autopause() {
    let mut h = Harness::new();
    h.wake();
    h.start_block("t15", 3600, 1500, 0);
    h.advance_absent(310);
    assert_eq!(h.block_view().state, BlockState::PendingReentry);
    h.advance_absent(590); // total 900 → AUTO_PAUSED
    let v = h.block_view();
    assert_eq!(v.state, BlockState::Paused);
    assert!(v.auto_paused);
    h.advance_present(5);
    let v = h.block_view();
    assert!(v.return_prompt_pending);
    assert!(!v.can_claim_idle);
    let e = h.err("CLAIM_IDLE", json!({}));
    common::assert_code(&e, "E_IDLE_NOT_CLAIMABLE");
}

/// T25: PENDING_REENTRY with idle past autopause → PAUSED with
/// `remaining_ping_seconds` computed from the RETAINED next_ping deadline;
/// resume schedule uses it.
#[test]
fn t25_autopause_freezes_remaining_ping() {
    let mut h = Harness::new();
    h.wake();
    h.start_block("t25", 3600, 1500, 0);
    h.advance_present(100); // 100 s into the interval
    h.advance_absent(1000); // threshold → PENDING_REENTRY → autopause at 900
    let v = h.block_view();
    assert_eq!(v.state, BlockState::Paused);
    assert!(v.auto_paused);
    // remaining ≈ 1500 − 100 − (idle from onset consumed nothing —
    // frozen against onset, §4.2) → next ping ~1400 after resume.
    h.advance_present(5);
    h.ok("KEEP_PAUSED", json!({}));
    h.ok("RESUME", json!({}));
    let v = h.block_view();
    let next_in = v.next_ping_in_seconds.unwrap();
    assert!(
        (1380..=1400).contains(&next_in),
        "remaining preserved ~1400, got {next_in}"
    );
}

/// T27: PAUSED(auto) → return → `KEEP_PAUSED` → `auto_paused = false`,
/// span cleared; subsequent `RESUME` works normally.
#[test]
fn t27_keep_paused_clears_auto_state() {
    let mut h = Harness::new();
    h.wake();
    h.start_block("t27", 3600, 1500, 0);
    h.advance_absent(1000);
    h.advance_present(5);
    h.ok("KEEP_PAUSED", json!({}));
    let v = h.block_view();
    assert_eq!(v.state, BlockState::Paused);
    assert!(!v.auto_paused);
    assert!(v.pending_idle_span_seconds.is_none());
    h.ok("RESUME", json!({}));
    assert_eq!(h.block_view().state, BlockState::Active);
}

/// T28: ACTIVE from t=0, idle 0..301 → elapsed rolled back to 0; KEEP_PAUSED
/// → elapsed stays 0 (no phantom 301 s).
#[test]
fn t28_keep_paused_no_phantom_time() {
    let mut h = Harness::new();
    h.wake();
    h.start_block("t28", 3600, 1500, 0);
    h.advance_absent(305);
    assert_eq!(h.block_view().state, BlockState::PendingReentry);
    h.advance_present(5);
    h.ok("KEEP_PAUSED", json!({}));
    assert_eq!(
        h.elapsed_live(),
        0,
        "disclaimed idle must not survive (T28)"
    );
    assert!(h.has_logged("BLOCK_PAUSED"));
}

/// T35: overtime crossing during pre-threshold idle is rolled back
/// (`overtime_started = false`); resumed work re-crosses planned →
/// OVERTIME_STARTED emitted on the NEW upward crossing.
#[test]
fn t35_overtime_reset_and_reemit() {
    let mut h = Harness::new();
    h.wake();
    // Planned 120: work 100 s, then go idle while elapsed keeps accruing
    // live past 120 (overtime), then threshold rolls it back below 120.
    h.start_block("t35", 120, 1500, 0);
    h.advance_present(100);
    h.advance_absent(310); // idle ≥ 300; elapsed_live hit 410 → overtime
    let v = h.block_view();
    assert_eq!(v.state, BlockState::PendingReentry);
    assert!(
        !v.overtime_started,
        "rollback below planned resets the latch"
    );
    assert_eq!(h.elapsed_live(), 100);
    assert_eq!(h.logged_count("OVERTIME_STARTED"), 1);
    // Return and keep working → re-cross → second emission.
    h.advance_present(5);
    h.ok("CLAIM_IDLE", json!({})); // credits the idle span
    h.advance_present(30);
    assert_eq!(
        h.logged_count("OVERTIME_STARTED"),
        2,
        "re-crossing re-emits"
    );
    assert!(h.block_view().overtime_started);
}

/// T36: sub-threshold idle 200 s, then OS suspend → rollback subtracts the
/// 200 s; resume 100 s later (total 300 ≤ autopause) → CLAIM adds 300 with
/// no double-count; resume 800 s later (total 1000 > autopause) → PAUSED
/// (auto) BEFORE the prompt, no claim offered.
#[test]
fn t36_suspend_during_idle_claim_and_autopause_halves() {
    // Half A: resume after 100 s.
    let mut h = Harness::new();
    h.wake();
    h.start_block("t36a", 3600, 1500, 0);
    h.advance_present(200);
    h.advance_absent(200); // idle onset at 200; idle span 200 (pre-threshold)
    h.clocks.suspend(100); // suspend while idle onset active
    h.tick_observed(200); // post-resume tick: idle counter frozen at 200
    let v = h.block_view();
    assert_eq!(
        v.state,
        BlockState::PendingReentry,
        "suspend routes through PENDING_REENTRY"
    );
    assert_eq!(
        h.elapsed_live(),
        200,
        "pre-threshold idle rolled back (T36)"
    );
    assert!(h.has_logged("SYSTEM_SUSPENDED"));
    // User returns → prompt span = 300 (200 idle + 100 suspend).
    h.last_input = h.clocks.uptime();
    h.tick_observed(0);
    let v = h.block_view();
    assert!(v.return_prompt_pending);
    let evs = h.events();
    let span = evs
        .iter()
        .find(|e| e.name == "IDLE_RETURN_PROMPTED")
        .and_then(|e| e.payload["span_seconds"].as_i64())
        .unwrap();
    assert!(
        (295..=300).contains(&span),
        "span must include suspend (got {span})"
    );
    h.ok("CLAIM_IDLE", json!({}));
    assert_eq!(
        h.elapsed_live(),
        500,
        "200 work + 300 claimed, no double-count"
    );

    // Half B: resume 800 s later → total 1000 > autopause → PAUSED(auto)
    // BEFORE the prompt; no claim offered.
    let mut h = Harness::new();
    h.wake();
    h.start_block("t36b", 3600, 1500, 0);
    h.advance_present(200);
    h.advance_absent(200);
    h.clocks.suspend(800);
    h.tick_observed(200); // suspend routing → PENDING_REENTRY
    h.tick_observed(200); // continued absence → autopause (span 1000 > 900)
    let v = h.block_view();
    assert_eq!(
        v.state,
        BlockState::Paused,
        "autopause precedes the prompt (T36)"
    );
    assert!(v.auto_paused);
    h.last_input = h.clocks.uptime();
    h.tick_observed(0);
    let v = h.block_view();
    assert!(v.return_prompt_pending);
    assert!(!v.can_claim_idle, "no claim offered past autopause");
    // Order: AUTO_PAUSED was logged before IDLE_RETURN_PROMPTED.
    let page = h
        .engine
        .history(&timekeeper_engine::HistoryQuery {
            event_type: None,
            limit: 50,
            offset: 0,
        })
        .unwrap();
    let types: Vec<&str> = page.rows.iter().map(|r| r.event_type.as_str()).collect();
    let auto_at = types.iter().position(|t| *t == "AUTO_PAUSED");
    let prompt_at = types.iter().position(|t| *t == "IDLE_RETURN_PROMPTED");
    // history is newest-first; AUTO_PAUSED must be NEWER than... wait, the
    // autopause precedes the prompt in time, so its id is lower → position
    // in a newest-first list is HIGHER. Assert accordingly:
    let (auto_at, prompt_at) = (auto_at.unwrap(), prompt_at.unwrap());
    assert!(
        auto_at > prompt_at,
        "AUTO_PAUSED must precede IDLE_RETURN_PROMPTED in time"
    );
}

/// T37: sub-threshold idle 100 s → input returns (anchors cleared) → work
/// 600 s → OS suspend → elapsed unchanged (no stale rollback).
#[test]
fn t37_subthreshold_return_clears_anchors() {
    let mut h = Harness::new();
    h.wake();
    h.start_block("t37", 3600, 1500, 0);
    h.advance_present(100);
    h.advance_absent(100); // onset; sub-threshold
    h.advance_present(10); // return clears anchors (§8.3)
    assert_eq!(h.elapsed_live(), 210, "sub-threshold idle counted as work");
    h.clocks.suspend(500);
    h.tick_observed(0);
    // T37's essence: the suspend rolls NOTHING back — the cleared anchors
    // mean the elapsed of 210 s (100 work + 100 sub-threshold idle + 10
    // present) is untouched by the fresh absence routing.
    assert_eq!(
        h.elapsed_live(),
        210,
        "no stale rollback after anchors cleared (T37)"
    );
    assert_eq!(h.block_view().state, BlockState::PendingReentry);
    // The suspend anchored a fresh absence; claiming restores nothing extra.
}

/// T38: +3600 s forward wall-clock jump during idle → boottime monotonic
/// `idle_span = 400` (not 4000); CLAIM_IDLE adds 400.
#[test]
fn t38_wall_jump_does_not_inflate_span() {
    let mut h = Harness::new();
    h.wake();
    h.start_block("t38", 3600, 1500, 0);
    h.advance_absent(400);
    h.clocks.jump_wall(3600);
    h.tick_observed(400);
    h.last_input = h.clocks.uptime();
    h.tick_observed(0);
    let evs = h.events();
    let span = evs
        .iter()
        .find(|e| e.name == "IDLE_RETURN_PROMPTED")
        .and_then(|e| e.payload["span_seconds"].as_i64())
        .unwrap();
    assert!(
        (395..=400).contains(&span),
        "span must come from the boottime anchor, not wall clock (got {span})"
    );
}

/// T41: unanswered return prompt + sustained presence for
/// `return_prompt_timeout_seconds` → auto-CLAIM_IDLE (claimable) logged
/// `auto = true`; the timer never freezes indefinitely.
#[test]
fn t41_presence_timeout_auto_claims() {
    let mut h = Harness::new();
    h.set("return_prompt_timeout_seconds", json!(60));
    h.wake();
    h.start_block("t41", 3600, 1500, 0);
    h.advance_present(100);
    h.advance_absent(400);
    h.advance_present(5); // return → prompt
    assert!(h.block_view().return_prompt_pending);
    let _ = h.events();
    h.advance_present(70); // sustained presence > 60 s
    let v = h.block_view();
    assert_eq!(v.state, BlockState::Active, "auto-claim resumed the block");
    let evs = h.events();
    let answered = evs
        .iter()
        .find(|e| e.name == "RETURN_PROMPT_ANSWERED")
        .expect("auto answer event");
    assert_eq!(answered.payload["auto"], serde_json::json!(true));
}

/// T41 (auto half): presence timeout on an AUTO-PAUSED prompt → auto-keep
/// with `BLOCK_PAUSED(reason=auto_timeout)` and `auto_paused` cleared.
#[test]
fn t41_presence_timeout_auto_keeps_paused() {
    let mut h = Harness::new();
    h.set("return_prompt_timeout_seconds", json!(60));
    h.wake();
    h.start_block("t41b", 3600, 1500, 0);
    h.advance_absent(1000); // autopause
    h.advance_present(5); // return → prompt (no claim)
    assert!(h.block_view().return_prompt_pending);
    let _ = h.events();
    h.advance_present(70);
    let v = h.block_view();
    assert_eq!(v.state, BlockState::Paused);
    assert!(!v.auto_paused);
    let evs = h.events();
    assert!(evs.iter().any(|e| e.name == "RETURN_PROMPT_ANSWERED"));
    let page = h
        .engine
        .history(&timekeeper_engine::HistoryQuery {
            event_type: Some("BLOCK_PAUSED".into()),
            limit: 1,
            offset: 0,
        })
        .unwrap();
    assert_eq!(
        page.rows[0].payload["reason"], "auto_timeout",
        "auto-keep logs reason=auto_timeout"
    );
}

/// T46: prompt pending → user types 30 s (presence = 30) → re-idles →
/// immediately auto-disposes crediting span + 30 with a fresh back-dated
/// onset; elapsed = 730 preserved (T56 continuation covered separately).
#[test]
fn t46_reidle_auto_dispose_credits_presence() {
    let mut h = Harness::new();
    h.wake();
    h.start_block("t46", 3600, 1500, 0);
    h.advance_present(100);
    h.advance_absent(600); // ≥ threshold → PENDING_REENTRY (idle since 100)
    h.step_present(30); // return; presence accrues ~30 s at 1 Hz ticks
    assert!(h.block_view().return_prompt_pending);
    let _ = h.events();
    h.advance_absent(320); // re-idle ≥ threshold → immediate auto-dispose
    let evs = h.events();
    let answered = evs
        .iter()
        .find(|e| e.name == "RETURN_PROMPT_ANSWERED")
        .expect("auto disposition");
    assert_eq!(answered.payload["auto"], serde_json::json!(true));
    assert_eq!(
        answered.payload["presence_seconds"]
            .as_i64()
            .map(|s| (25..=35).contains(&s)),
        Some(true),
        "presence ~30 credited"
    );
    // 100 work + ~600 span + ~30 presence, credited once (± chunk wobble).
    let elapsed = h.elapsed_live();
    assert!(
        (725..=745).contains(&elapsed),
        "100 work + 600 span + 30 presence ≈ 730 (T46), got {elapsed}"
    );
    // After the back-dated fresh onset the block is in a NEW absence
    // episode (PENDING_REENTRY) with the credit preserved — that is the
    // designed ADR-031 behavior, not a bug.
    assert_eq!(h.block_view().state, BlockState::PendingReentry);
}

/// T56: full sequence — work 100 → idle → return span 600 → type 30 →
/// re-idle → auto-CLAIM credits 730, back-dates a fresh onset; the next
/// rollback clamps to the fresh heartbeat anchor (~0), preserving 730.
#[test]
fn t56_reidle_fresh_onset_preserves_elapsed() {
    let mut h = Harness::new();
    h.wake();
    h.start_block("t56", 3600, 1500, 0);
    h.advance_present(100);
    h.advance_absent(310); // threshold crossing → rollback to 100
    h.advance_absent(300); // absence continues to span ~600
    h.advance_present(30); // return; presence 30 s
    h.advance_absent(310); // re-idle ≥ threshold → auto-dispose (claim)
    let elapsed = h.elapsed_live();
    assert!(
        (725..=745).contains(&elapsed),
        "auto-claim credits 100+600+30 ≈ 730, got {elapsed}"
    );
    // The fresh onset was back-dated by the re-idle observation (~310 s).
    // Continued absence crosses the threshold again; the rollback clamps to
    // the claim-time heartbeat anchor (~0 accrued since), preserving 730.
    h.advance_absent(400);
    let v = h.block_view();
    assert_eq!(v.state, BlockState::PendingReentry);
    let elapsed = h.elapsed_live();
    assert!(
        (720..=745).contains(&elapsed),
        "fresh-onset rollback must clamp near zero (got {elapsed}, not 430-ish)"
    );
}

/// T55: a 2 s input pause during a pending prompt does NOT auto-dispose —
/// presence merely pauses; only `observed_idle ≥ idle_threshold` does.
#[test]
fn t55_brief_pause_does_not_dispose() {
    let mut h = Harness::new();
    h.set("return_prompt_timeout_seconds", json!(300));
    h.wake();
    h.start_block("t55", 3600, 1500, 0);
    h.advance_present(100);
    h.advance_absent(400);
    h.advance_present(5);
    assert!(h.block_view().return_prompt_pending);
    let _ = h.events();
    // 2 s pause (below threshold) — presence pauses, prompt stays.
    h.clocks.advance(2);
    h.tick_observed(2);
    h.clocks.advance(8);
    h.tick_observed(10);
    let v = h.block_view();
    assert!(
        v.return_prompt_pending,
        "brief pause must not dispose (T55)"
    );
    // Presence resumes.
    h.advance_present(20);
    assert!(h.block_view().return_prompt_pending);
}

/// T53: prompt pending with an OVERDUE retained ping deadline →
/// auto-CLAIM_IDLE (timeout path) schedules the next ping at
/// now + reentry_grace_seconds, not immediately.
#[test]
fn t53_auto_claim_overdue_ping_reanchors_to_grace() {
    let mut h = Harness::new();
    h.set("return_prompt_timeout_seconds", json!(60));
    h.wake();
    // Short interval so the deadline is overdue while the prompt pends.
    h.start_block("t53", 3600, 300, 0);
    h.advance_present(100);
    h.advance_absent(400); // threshold; ping deadline passed at 300
    h.advance_present(5); // prompt
    let _ = h.events();
    h.advance_present(70); // presence timeout → auto-claim
    let v = h.block_view();
    assert_eq!(v.state, BlockState::Active);
    let next_in = v.next_ping_in_seconds.unwrap();
    assert!(
        next_in > 0 && next_in <= 60,
        "overdue ping re-anchors to reentry_grace_seconds (got {next_in})"
    );
}

/// T30: OS suspend during ACTIVE, resume 20 min later (1200 s > autopause
/// 900) → routes through PENDING_REENTRY into AUTO_PAUSED; no immediate
/// ping on lid-open (deadline cleared, remaining preserved).
#[test]
fn t30_suspend_long_absence_autopaused_no_immediate_ping() {
    let mut h = Harness::new();
    h.wake();
    h.start_block("t30", 3600, 1500, 0);
    h.advance_present(100);
    h.clocks.suspend(1200);
    h.tick_observed(0); // resume tick: routes through PENDING_REENTRY
    h.tick_observed(1200); // absence continues → anchor-based autopause
    let v = h.block_view();
    assert_eq!(v.state, BlockState::Paused);
    assert!(v.auto_paused);
    assert!(
        v.next_ping_in_seconds.is_none(),
        "ping deadline cleared (T30)"
    );
    assert!(h.has_logged("SYSTEM_SUSPENDED"));
    assert!(h.has_logged("AUTO_PAUSED"));
    // And no ping fired at resume:
    assert_eq!(h.logged_count("PING_EMITTED"), 0);
}

/// T49: prompt pending after a 400 s absence → user types 30 s → OS
/// suspends → auto-dispose FIRST (credits 400 + 30), then the suspend routes
/// as a new absence without losing the 30 s of work.
#[test]
fn t49_suspend_during_prompt_disposes_first() {
    let mut h = Harness::new();
    h.wake();
    h.start_block("t49", 3600, 1500, 0);
    h.advance_present(100);
    h.advance_absent(400);
    h.advance_present(30); // prompt pending; presence = 30
    assert!(h.block_view().return_prompt_pending);
    let _ = h.events();
    h.clocks.suspend(200);
    h.tick_observed(30); // suspend detected while prompt pending
    let evs = h.events();
    assert!(
        evs.iter().any(|e| e.name == "RETURN_PROMPT_ANSWERED"),
        "prompt auto-disposed before routing the suspend"
    );
    let v = h.block_view();
    // Credited 100 work + 400 span + 30 presence = 530; suspend NOT accrued.
    assert_eq!(v.state, BlockState::PendingReentry, "routed as new absence");
    assert_eq!(h.elapsed_live(), 530, "the 30 s of work is preserved (T49)");
    assert!(evs.iter().any(|e| e.name == "SYSTEM_SUSPENDED"));
}
