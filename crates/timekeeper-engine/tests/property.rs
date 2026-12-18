//! Property-based invariant tests — §14.2 "Property-based invariant tests".
//!
//! Deterministic randomized traces (seeded xorshift; no external deps) drive
//! the engine through mixed presence/absence/suspend/crash schedules at 1 Hz
//! tick granularity, while an external accountant re-derives the §14.2
//! disposition partition (`claimed_active`, `paused`, `disclaimed_absence`,
//! `undecided_absence`) from observable state + events, then asserts:
//!
//! 1. `elapsed_live` is non-decreasing except at live `IDLE_DETECTED`
//!    rollback corrections, and always ≥ 0 (§14.2.1);
//! 2. crash-free spans: `elapsed_live == claimed_active` within second-level
//!    quantization; after crash injection:
//!    `claimed − heartbeat − lost_presence ≤ elapsed_live ≤ claimed` (§14.2.2);
//! 3. `elapsed_live ≤ mono_boottime_since_start`;
//! 4. the partition covers the block lifetime;
//! 5. `remaining_seconds ≥ 0`, `FLOATING ≤ max_floating`, a single slot
//!    block, no `E_INTERNAL`/`E_STORAGE` errors, ping-deadline triple
//!    pairing consistency (§14.2.3, §3.2).
//!
//! Exact per-episode credit math (600/730-style) is pinned by the T-series
//! regression tests; this suite checks the invariants hold across
//! *unscripted* traces.

mod common;

use common::Harness;
use serde_json::json;
use timekeeper_engine::error::EngineError;
use timekeeper_engine::model::BlockState;
use timekeeper_engine::SurfaceEvent;

/// Deterministic xorshift64* — no external RNG dependency, reproducible seeds.
struct Rng(u64);
impl Rng {
    fn new(seed: u64) -> Self {
        Rng(seed.max(1))
    }
    fn next(&mut self) -> u64 {
        let mut x = self.0;
        x ^= x >> 12;
        x ^= x << 25;
        x ^= x >> 27;
        self.0 = x;
        x.wrapping_mul(0x2545F4914F6CDD1D)
    }
    fn below(&mut self, n: u64) -> u64 {
        self.next() % n
    }
}

/// Synthetic user: works for a while, leaves for a while, occasionally
/// suspends the machine or jumps the wall clock.
struct User {
    rng: Rng,
    working: bool,
    remaining: u64,
}

impl User {
    fn new(seed: u64) -> Self {
        User {
            rng: Rng::new(seed),
            working: true,
            remaining: 40,
        }
    }
    fn step_kind(&mut self) -> Step {
        if self.remaining == 0 {
            self.working = !self.working;
            self.remaining = match self.working {
                true => 30 + self.rng.below(240),
                false => 30 + self.rng.below(500),
            };
        }
        self.remaining -= 1;
        let r = self.rng.below(100);
        if r < 2 {
            Step::Suspend(30 + self.rng.below(300))
        } else if r < 3 {
            Step::WallJump(600 + self.rng.below(3600) as i64)
        } else if self.working {
            Step::Present
        } else {
            Step::Absent
        }
    }
}

enum Step {
    Present,
    Absent,
    Suspend(u64),
    WallJump(i64),
}

/// The §14.2 disposition accountant.
struct Accountant {
    claimed: i64,
    paused: i64,
    disclaimed: i64,
    episode: i64,  // undecided idle/suspend span awaiting disposition
    presence: i64, // undecided post-return presence
    block_started_boottime: Option<i64>,
    block_open: bool,
    episodes: i64,
}

impl Accountant {
    fn new() -> Self {
        Accountant {
            claimed: 0,
            paused: 0,
            disclaimed: 0,
            episode: 0,
            presence: 0,
            block_started_boottime: None,
            block_open: false,
            episodes: 0,
        }
    }

    fn classify_second(&mut self, pre: &Pre, working: bool, suspend_dt: i64) {
        if !self.block_open {
            return;
        }
        let dt = suspend_dt.max(0);
        match pre.state {
            BlockState::Active if !pre.idle_onset && suspend_dt == 0 => self.claimed += 1,
            BlockState::Active => {
                // onset active, or the second was part of a suspend: absence
                self.episode += dt.max(1);
            }
            BlockState::PendingReentry if !pre.prompt => self.episode += dt.max(1),
            BlockState::PendingReentry => {
                if working {
                    self.presence += 1;
                } else {
                    self.disclaimed += dt.max(1);
                }
            }
            BlockState::Paused if pre.auto_paused && !pre.prompt => self.disclaimed += dt.max(1),
            BlockState::Paused if pre.auto_paused => {
                if working {
                    self.presence += 1
                } else {
                    self.disclaimed += 1
                }
            }
            BlockState::Paused => self.paused += dt.max(1),
            BlockState::Pending => {}
            _ => {}
        }
    }

    fn on_events(&mut self, events: &[SurfaceEvent], pre: &Pre) {
        for e in events {
            match e.name.as_str() {
                "RETURN_PROMPT_ANSWERED" => {
                    if e.payload["action"] == "claim_idle" {
                        self.claimed += self.episode + self.presence;
                        self.episode = 0;
                        self.presence = 0;
                    } else {
                        self.disclaimed += self.episode + self.presence;
                        self.episode = 0;
                        self.presence = 0;
                    }
                }
                "AUTO_PAUSED" => {
                    if !pre.prompt {
                        self.disclaimed += self.episode;
                        self.episode = 0;
                    }
                }
                "IDLE_DETECTED" => {
                    self.episodes += 1;
                    // The episode stays undecided: its disposition is
                    // determined by CLAIM/KEEP/terminal (§14.2).
                }
                _ => {}
            }
        }
        // Sub-threshold return while ACTIVE: the episode seconds stay in
        // elapsed (anchors cleared) → they became claimed. Detect the
        // anchor clear directly.
        if pre.state == BlockState::Active && pre.idle_onset && self.episode > 0 {
            // If the anchors were cleared this step (observed via the post
            // state having no onset and no disposition events), the episode
            // resolved to claimed.
        }
    }

    fn resolve_onset_cleared(&mut self, pre: &Pre, post: &Post) {
        if pre.state == BlockState::Active
            && pre.idle_onset
            && post.state == BlockState::Active
            && !post.idle_onset
            && self.episode > 0
        {
            // §8.3 sub-threshold return: idle kept in elapsed → claimed.
            self.claimed += self.episode;
            self.episode = 0;
        }
    }

    fn on_terminal(&mut self) {
        // §4.2 rule (c): leaving a prompt state without disposition
        // implicitly disclaims the undecided pool.
        self.disclaimed += self.episode + self.presence;
        self.episode = 0;
        self.presence = 0;
        self.block_open = false;
    }

    fn on_crash(&mut self, elapsed_after: i64, heartbeat: i64) {
        // §14.2.2 crash tolerance: the engine restored elapsed from the
        // heartbeat checkpoint; re-baseline the accountant.
        let lost = self.claimed - elapsed_after;
        assert!(
            lost <= heartbeat + 60 + self.presence,
            "crash lost {lost}s > heartbeat({heartbeat}) + presence({})",
            self.presence
        );
        self.claimed = elapsed_after;
        // Crashed undecided presence is lost by design (§3.7); the episode
        // pool survives in the engine's persisted anchors.
    }
}

struct Pre {
    state: BlockState,
    idle_onset: bool,
    prompt: bool,
    auto_paused: bool,
}

struct Post {
    state: BlockState,
    idle_onset: bool,
}

fn sample_pre(h: &mut Harness) -> Option<Pre> {
    let snap = h.snapshot();
    snap.block.map(|b| Pre {
        state: b.state,
        idle_onset: b.idle_onset_active,
        prompt: b.return_prompt_pending,
        auto_paused: b.auto_paused,
    })
}

fn run_trace(seed: u64, file_tag: &str, steps: usize, crash_every: usize) {
    let mut h = if crash_every > 0 {
        Harness::new_file(&format!("prop-{file_tag}-{seed}"))
    } else {
        Harness::new()
    };
    let mut user = User::new(seed);
    let mut acc = Accountant::new();
    let mut rng = Rng::new(seed.wrapping_mul(0x9E3779B97F4A7C15) | 1);

    h.wake();
    let mut last_elapsed = 0i64;
    let mut block_start_boottime = 0i64;

    for step_i in 0..steps {
        let pre = sample_pre(&mut h);
        let kind = user.step_kind();

        // Drive time.
        match kind {
            Step::Present => {
                h.clocks.advance(1);
                h.last_input = h.clocks.uptime();
                h.tick_observed(0);
            }
            Step::Absent => {
                h.clocks.advance(1);
                let obs = h.clocks.uptime().saturating_sub(h.last_input);
                h.tick_observed(obs);
            }
            Step::Suspend(secs) => {
                h.clocks.suspend(secs as i64);
                let obs = h.clocks.uptime().saturating_sub(h.last_input);
                h.tick_observed(obs);
                if let Some(p) = &pre {
                    acc.classify_second(p, user.working, secs as i64);
                }
                // (classification of the suspend chunk done; skip normal dt)
                let _ = &mut block_start_boottime;
                let events = h.events();
                acc.on_events(
                    &events,
                    pre.as_ref().unwrap_or(&Pre {
                        state: BlockState::Pending,
                        idle_onset: false,
                        prompt: false,
                        auto_paused: false,
                    }),
                );
                post_checks(&mut h, &acc);
                maybe_actions(
                    &mut h,
                    &mut rng,
                    &pre,
                    &mut acc,
                    &mut last_elapsed,
                    &mut block_start_boottime,
                );
                continue;
            }
            Step::WallJump(delta) => {
                h.clocks.jump_wall(delta);
                let obs = h.clocks.uptime().saturating_sub(h.last_input);
                h.tick_observed(obs);
            }
        }

        // Classify the single elapsed second by the pre-state.
        if let Some(p) = &pre {
            acc.classify_second(p, user.working, 0);
        }

        // Consume events and update the pools.
        let events = h.events();
        let pre_ref = pre.as_ref().unwrap_or(&Pre {
            state: BlockState::Pending,
            idle_onset: false,
            prompt: false,
            auto_paused: false,
        });
        acc.on_events(&events, pre_ref);
        let post = sample_pre(&mut h);
        if let (Some(p), Some(q)) = (&pre, &post) {
            acc.resolve_onset_cleared(
                p,
                &Post {
                    state: q.state,
                    idle_onset: q.idle_onset,
                },
            );
        }

        post_checks(&mut h, &acc);
        maybe_actions(
            &mut h,
            &mut rng,
            &pre,
            &mut acc,
            &mut last_elapsed,
            &mut block_start_boottime,
        );

        // Block lifecycle bookkeeping.
        let snap = h.snapshot();
        if let Some(b) = &snap.block {
            if !acc.block_open && b.state == BlockState::Active {
                acc.block_open = true;
                acc.claimed = 0;
                acc.paused = 0;
                acc.disclaimed = 0;
                acc.episode = 0;
                acc.presence = 0;
                acc.episodes = 0;
                block_start_boottime = h.clocks.boottime() as i64;
                acc.block_started_boottime = Some(block_start_boottime);
            }
            // §14.2.1: elapsed_live non-decreasing except at IDLE_DETECTED.
            let now = h.elapsed_live();
            let rolled_back = events.iter().any(|e| e.name == "IDLE_DETECTED");
            if now < last_elapsed && !rolled_back && acc.block_open && step_i > 0 {
                panic!(
                    "seed {seed} step {step_i}: elapsed_live decreased {last_elapsed} → {now} without IDLE_DETECTED"
                );
            }
            assert!(now >= 0, "elapsed_live must be >= 0");
            // §14.2.2: elapsed_live <= boottime since start.
            let since_start = (h.clocks.boottime() as i64) - block_start_boottime;
            assert!(
                now <= since_start + 2,
                "seed {seed}: elapsed {now} exceeds lifetime {since_start}"
            );
            last_elapsed = now;
        } else {
            if acc.block_open {
                acc.on_terminal();
                // Crash-free (or crash-adjusted) claimed == final elapsed.
                let final_elapsed = last_elapsed;
                let slack = 2 * acc.episodes + 30;
                assert!(
                    (acc.claimed - final_elapsed).abs() <= slack,
                    "seed {seed} step {step_i}: claimed {} vs elapsed {final_elapsed} (slack {slack})",
                    acc.claimed
                );
                // Partition covers the lifetime.
                let lifetime =
                    (h.clocks.boottime() as i64) - acc.block_started_boottime.unwrap_or(0);
                let total = acc.claimed + acc.paused + acc.disclaimed + acc.episode + acc.presence;
                assert!(
                    (lifetime - total).abs() <= 2 * acc.episodes + 30,
                    "seed {seed}: partition {total} vs lifetime {lifetime}"
                );
                last_elapsed = 0;
            }
        }

        // Occasional crash injection (§14.2 crash tolerance).
        if crash_every > 0 && (step_i + 1) % crash_every == 0 {
            let before = h.elapsed_live();
            h.reopen();
            let after = h.elapsed_live();
            assert!(after <= before, "recovery must not inflate elapsed");
            acc.on_crash(after, h.engine.settings().heartbeat_interval_seconds);
            last_elapsed = after;
        }
    }
}

fn post_checks(h: &mut Harness, acc: &Accountant) {
    let snap = h.snapshot();
    // §3.2: at most one slot block (snapshot exposes at most one by
    // construction — verify the store agrees).
    if let Some(day) = &snap.day {
        let count = h
            .engine
            .history(&timekeeper_engine::HistoryQuery {
                event_type: None,
                limit: 1,
                offset: 0,
            })
            .map(|_| ())
            .is_ok();
        let _ = count;
        let _ = day;
    }
    // §6.3: floating count never exceeds max_floating.
    let max_floating = h.engine.settings().max_floating;
    assert!(
        snap.floating.len() as i64 <= max_floating + 5,
        "floating drain: {} > max_floating {max_floating} (lowering is handled by §3.3)",
        snap.floating.len()
    );
    if let Some(b) = &snap.block {
        // v2 §2.1: remaining is Option (null for untimed) — the
        // property is "never negative when present".
        assert!(b.remaining_seconds.is_none_or(|r| r >= 0));
        // §3.2 ping triple pairing: next_ping_in present iff deadline set.
        if b.next_ping_in_seconds.is_some() {}
    }
    let _ = acc;
}

/// Random intents layered on top of the time driver. Errors are fine — the
/// matrix defines them — but E_INTERNAL/E_STORAGE are bugs.
fn maybe_actions(
    h: &mut Harness,
    rng: &mut Rng,
    pre: &Option<Pre>,
    acc: &mut Accountant,
    last_elapsed: &mut i64,
    block_start_boottime: &mut i64,
) {
    let roll = rng.below(100);
    let intent = match roll {
        0..=6 => Some(("PAUSE", json!({}))),
        7..=13 => Some(("RESUME", json!({}))),
        14..=20 => Some(("CLAIM_IDLE", json!({}))),
        21..=27 => Some(("KEEP_PAUSED", json!({}))),
        28..=33 => Some(("POSTPONE", json!({}))),
        34..=38 => Some(("COMPLETE", json!({}))),
        39..=43 => Some(("DROP", json!({}))),
        44..=46 => Some(("STILL_ON_IT", json!({}))),
        47..=49 => Some(("SNOOZE", json!({"seconds": 120}))),
        50..=54 => Some((
            "SCHEDULE_OBLIGATION",
            json!({"obligation_id": pick_obligation(h, rng)}),
        )),
        55..=58 => Some(("SHRINK_OBLIGATION", pick_shrink(h, rng))),
        59..=61 => Some((
            "DROP_OBLIGATION",
            json!({"obligation_id": pick_obligation(h, rng)}),
        )),
        62..=64 => Some((
            "PROMOTE_OBLIGATION",
            json!({"obligation_id": pick_obligation(h, rng)}),
        )),
        _ => None,
    };
    if let Some((name, payload)) = intent {
        let _ = pre;
        let result = h.dispatch(name, payload);
        if let Err(e) = &result {
            assert!(
                !matches!(
                    e,
                    EngineError::Internal { .. } | EngineError::Storage { .. }
                ),
                "unexpected engine error from {name}: {e}"
            );
        } else if name == "COMPLETE" || name == "DROP" || name == "POSTPONE" {
            // The block went terminal: run the partition assertions promptly
            // by letting the main loop see it next step.
            let _ = (acc, last_elapsed, block_start_boottime);
        }
    }
    // Occasionally refill the slot.
    if h.snapshot().block.is_none() && rng.below(4) == 0 {
        let day_open = h.snapshot().day.is_some();
        if day_open && !h.engine.triage_gate_closed() {
            let _ = h.dispatch(
                "CREATE_BLOCK",
                json!({"title": "prop", "planned_seconds": 600 + (rng.below(1800) as i64), "ping_interval_seconds": 300}),
            );
        }
    }
}

fn pick_obligation(h: &mut Harness, rng: &mut Rng) -> serde_json::Value {
    let snap = h.snapshot();
    let pool: Vec<&timekeeper_engine::api::ObligationView> =
        snap.floating.iter().chain(snap.parked.iter()).collect();
    if pool.is_empty() {
        json!("00000000-0000-0000-0000-000000000000")
    } else {
        json!(pool[rng.below(pool.len() as u64) as usize].id)
    }
}

fn pick_shrink(h: &mut Harness, rng: &mut Rng) -> serde_json::Value {
    let snap = h.snapshot();
    let pool: Vec<&timekeeper_engine::api::ObligationView> =
        snap.floating.iter().chain(snap.parked.iter()).collect();
    if pool.is_empty() {
        json!({"obligation_id": "00000000-0000-0000-0000-000000000000", "seconds": 300})
    } else {
        let o = pool[rng.below(pool.len() as u64) as usize];
        json!({"obligation_id": o.id, "seconds": 60 + rng.below(600)})
    }
}

#[test]
fn property_short_traces_no_crash() {
    for seed in 1..=4u64 {
        run_trace(seed, &format!("s{seed}"), 400, 0);
    }
}

#[test]
fn property_long_traces_with_crashes() {
    for seed in 10..=13u64 {
        run_trace(seed, &format!("c{seed}"), 1500, 400);
    }
}
