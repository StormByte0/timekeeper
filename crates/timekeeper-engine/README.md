# timekeeper-engine

The Timekeeper core engine, implemented against **TK-DESIGN-001 v1.5.4**
(archived at `docs/spec/`). UI-free and shell-free by design: it owns the
rolling day, the single focus block, ping scheduling, the capped obligation
queue, triage, idle handling and crash recovery — and nothing else.

**Deviation policy:** every departure from a literal spec reading is recorded
in [`docs/DEVIATIONS.md`](../../docs/DEVIATIONS.md) with reasoning and a
revisit trigger. Nothing deviates silently.

## Module map (spec traceability)

| Module | Spec sections | Contents |
|---|---|---|
| `clocks.rs` | §2.4 | `Clocks` trait: uptime monotonic (excludes suspend), boottime monotonic (includes suspend), wall UTC, per-boot UUID. Linux/macOS/Windows implementations + `SimClocks` test double (advance / suspend / jump-wall / reboot). |
| `model.rs` | §3 | `Day`, `Block`, `Obligation`, `RecurringCheck`, `EventRow` + all enums; event-type constants (`ev::*`); RFC3339 timestamp helpers. |
| `settings.rs` | §3.5 | Every settings key with defaults, ranges, cross-validation (`idle_threshold < idle_autopause`, prewarn < interval, min_chunk ≤ interval, hotkey uniqueness) and the §5.3 bounds feature. |
| `store.rs` | §3, §11 | SQLite (rusqlite bundled): WAL, FULL/NORMAL durability split, forward-only migrations, append-only event log, persisted intent dedup, all entity CRUD. Private to the crate — surfaces never get a handle (ADR-004). |
| `api.rs` | §10 | `IntentEnvelope`, `SurfaceEvent`, `StateSnapshot` (with `elapsed_live`, `as_of_ts` anchor), views for day/block/obligations. |
| `error.rs` | §10.4 | All `E_*` codes; `E_IDEMPOTENT_REPLAY` is success-equivalent. |
| `engine/mod.rs` | §2, §11 | Engine struct, sole-writer dispatch, transaction helper with outbox rollback, heartbeat stamp cases (§3.2), ping-deadline triple / idle-anchor quadruple writers, snapshot, §11 startup recovery. |
| `engine/intents.rs` | §10.1, §14.2 matrix | Every intent handler with the exact matrix preconditions. |
| `engine/tick.rs` | §4.2, §5, §8 | The 1 Hz time-driven machine: idle onset/clear, threshold crossing + rollback, autopause (anchor-based), return-prompt composition, presence accumulation + timeout/re-idle auto-disposition, ping/prewarn/timeout, overtime, suspend divergence routing, triage reopen, recurring checks. |

## Invariants worth knowing when hacking on it

* **`elapsed_live` is the only live read** (§3.2): persisted
  `elapsed_seconds` / `elapsed_at_heartbeat` are checkpoints. All
  consumers (snapshot, postpone, obligation creation) must read
  `Engine::elapsed_live()` — and obligation creation takes an explicit
  pre-stamp capture (DEVIATIONS #3).
* **Atomic pairs:** every ping-deadline write goes through
  `set_ping_deadline`/`clear_ping_deadline`; every idle anchor through
  `set_idle_onset`/`clear_idle_anchors`. These are the only writers of
  those fields (§3.2 pairing invariants).
* **Heartbeats are suppressed during an idle onset** — required for the
  §3.2 rollback formula to roll back the full pre-threshold span (T50).
  See DEVIATIONS #1 before "fixing" that.
* **One transaction per mutation**: intents run inside
  `Engine::dispatch`'s transaction (dedup row + effects commit atomically);
  tick steps run their own short transactions with the §11 durability
  split. Failed intents leave no outbox trace (§13.10).

## Running the suite

```sh
cargo test -p timekeeper-engine        # 82 tests: matrix + T-series + property
cargo clippy -p timekeeper-engine --all-targets
```

See `docs/TESTING.md` for the full spec-test ↔ engine-test coverage map.
