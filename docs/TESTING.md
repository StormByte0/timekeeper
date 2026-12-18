# Testing

The engine test suite lives in `crates/timekeeper-engine/tests/` and runs on
in-memory SQLite with `SimClocks` (advance / suspend / wall-jump / reboot are
first-class test operations — §14's "randomized event traces (including
idle, OS suspend/resume, forward/backward wall-clock jumps, and
crash/restart injection)" is exactly what the driver supports).

Run everything:

```sh
cargo test -p timekeeper-engine        # 82 tests
cargo clippy -p timekeeper-engine --all-targets
cargo fmt --check
```

## Coverage map: spec §14.1 T-series → engine tests

| Test file | Spec tests covered |
|---|---|
| `matrix.rs` | The exhaustive §14.2 `BlockState × Intent` matrix (all 84 cells), the `OK†` claim footnote, terminal slot clearing |
| `triage_day.rs` | AC #1, AC #15, T16, T18, T19, T20, T26, T29, T34, T39, T43, §6.9 sleep preservation, §7.2 rolling day |
| `ping_flow.rs` | AC #2 (T8), T4, T21, T22, T23, T31, T33, T45, ping-timeout re-emit/auto-snooze, §13.1 no overlapping pings, §5.5 no-day suppression, snooze bounds, prewarn dedupe |
| `obligations.rs` | AC #4, AC #5, AC #6, AC #7, T5, T9, T10, T11, T17, §6.4 lineage-completion, §3.3 natural drain on cap lowering, ADR-010 frictionless drop |
| `idle_flow.rs` | T1, T2, T3, T15, T25, T27, T28, T30, T35, T36, T37, T38, T41 (both halves), T46, T49, T53, T55, T56 |
| `recovery.rs` | AC #8 (T12), T14, T24, T42, T44, T47, T48, T51, T52, T54, reboot wall-fallback, no double-ping on recovery |
| `settings_recurring.rs` | §3.5 ranges + cross-validation + hotkey conflicts, quiet-mode-via-settings parity, T13 idempotency, §3.6 recurring check lifecycle (due/ack/no-stack/wait-for-ping/quiet/sleep-wake re-anchor), history filtering, §5.3 bounds feature state |
| `property.rs` | §14.2 property invariants over randomized traces (see below) |

### Deliberately *not* engine tests

* **T6 / T7** — check-in surface focus stealing / hotkey chord behavior:
  these are OS/window-manager behaviors. They are shell acceptance items
  (docs/O1_SPIKE.md).
* **T40** — second-process fail-fast: exercised by the shell's advisory
  lock + single-instance plugin (ADR-003's packaging surface).
* **AC #12** — memory targets: engine-only ≤ 25 MB / pill-visible ≤ 120 MB
  measured on the shipping shell (O1).

### Tolerance notes

The spec's T-series numbers assume idealized continuous time; the test
harness ticks in discrete steps (1 s or 10 s chunks), so exact-value
assertions carry small documented windows (e.g. T56's 730 credited seconds
are asserted within ±10). Every window is annotated with the mechanism
that creates the slack (chunk quantization, heartbeat cadence). The
*invariants* (credited-once, no double-count, rollback clamps) are asserted
strictly.

## Property-based tests (§14.2)

`property.rs` runs deterministic seeded traces (xorshift64* — no external
RNG dep) through a synthetic user that works, leaves, suspends the machine,
and jumps the wall clock, while random intents land from the §14.2 matrix
menu. An external accountant re-derives the disposition partition
(`claimed_active`, `paused`, `disclaimed_absence`, `undecided_absence`)
from observable snapshots + events and asserts:

1. `elapsed_live` never decreases except at `IDLE_DETECTED` rollbacks, and
   never goes negative;
2. crash-free: `elapsed_live == claimed_active` within per-episode
   quantization slack; after crash injection: recovery loss ≤ heartbeat +
   lost presence (§14.2.2), and recovery never *inflates* elapsed;
3. `elapsed_live ≤ boottime since block start`;
4. the four-bucket partition covers the block lifetime;
5. `remaining_seconds ≥ 0`; floating count within cap (+ documented
   natural-drain allowance); no `E_INTERNAL`/`E_STORAGE` ever escapes.

`property_short_traces_no_crash` — 4 traces × 400 steps.
`property_long_traces_with_crashes` — 4 traces × 1500 steps with
`reopen()` crash injection every 400 steps.

## Store-level checks

* In-memory + file-backed stores are both exercised (crash tests reopen a
  real file with the same simulated clocks — the recovery seam is real,
  not mocked).
* WAL journal mode + durability switches are asserted implicitly by the
  FULL/NORMAL split around transactions (§11).
* The event log is append-only by construction: no `UPDATE`/`DELETE` code
  path exists for `event` (§11), and history pagination is covered by
  `settings_recurring::history_query_filters_by_type`.

## Manual / dogfood passes (out of scope for CI)

Per the spec's own dogfood triggers (ADR-008/011 revisit triggers), these
need human runs on real hardware — tracked in docs/O1_SPIKE.md:

* pre-warning being ignored vs distracting (ADR-006 revisit)
* parked items never resurfacing (ADR-008/022)
* deferral behavior and gate strictness (ADR-011)
* passive-attention crossing autopause unclaimable (ADR-013 dogfood note)
* chord discoverability (ADR-021)
* `reentry_grace_seconds` / `min_chunk` / heartbeat defaults (O4/O5)
