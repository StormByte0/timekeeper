# TK-DESIGN-002 Implementation Review — Resolutions

**Doc ID:** TK-V2-REVIEW
**Status:** Frozen (pre-implementation review of `TK-DESIGN-002` v2.0)
**Scope:** Every place the v2 spec is internally contradictory, under-specified,
or produces poor literal behavior, together with the resolution adopted for
this implementation. All resolutions below were approved by the spec owner on
2026-12-18 before engine work began.

This document is the companion of `DEVIATIONS.md`: entries here are *v2 design
decisions negotiated before coding*; `DEVIATIONS.md` records *implementation
readings* of the combined v1+v2 spec. Where a resolution below touches a v1
invariant, the v1 rule wins and the divergence is listed there too.

---

## R1. AC #1 is literally impossible in a typed language — restated (spec §5.3)

**Problem.** §5.3 acceptance criterion 1 demands "All 82 v1 engine tests
continue to pass without modification", but §2.2 deletes `SET_RECURRING_CHECK`
/ `ACK_RECURRING_CHECK` (three v1 tests drive them) and §2.1 / §5.1 make
`BlockView.planned_seconds` and `ObligationView.remaining_seconds` nullable
(~8 assertions compile-break).

**Resolution (approved).**
* Keep `SET_RECURRING_CHECK` / `ACK_RECURRING_CHECK` as **deprecated shims**
  operating on the single migrated legacy alert row (§5.1 migration; row id
  persisted in `meta.legacy_alert_id`). Shims preserve the v1 contract
  exactly: interval bounds 900–43200 validated with `E_PRECONDITION_FAILED`,
  event tokens `RECURRING_CHECK_DUE` / `RECURRING_CHECK_ACKED`, snapshot
  `recurring_check` view. The v2 paths (`CREATE_ALERT` … `SNOOZE_ALERT`) use
  the 60–86400 bounds and `ALERT_*` tokens.
* The remaining test edits are **mechanical `Option`-type adaptations only**
  (e.g. `assert_eq!(v.remaining_seconds, 0)` → `Some(0)`); zero behavioral
  changes.
* AC #1 is restated in `DEVIATIONS.md` accordingly.

## R2. `routine_instance` is not self-contained — three columns added (spec §1.2)

**Problem.** The instance table copies title/anchor/planned/on_unfinished but
omits `ping_interval_seconds`, `prewarn_seconds` and `window_remind_minutes`,
yet `START_ROUTINE` must build a block with a ping cadence and the tick must
evaluate the approaching-window cue. A literal reading forces re-reading the
template at start/tick time, so later template edits would retroactively
change today's materialized instance, and `DELETE_ROUTINE` would orphan the
behavior.

**Resolution (approved).** The three values are **resolved at materialization
and copied onto the instance** (inheriting `settings.default_ping_interval` /
`settings.default_prewarn` when the template leaves them null), making
instances fully decoupled from later template edits/deletes. Schema extension
recorded in `DEVIATIONS.md`.

## R3. `DELETE_ROUTINE` — cascade for UPCOMING, history retained (spec §5.2)

**Problem.** The spec is silent about already-materialized instances.

**Resolution (approved).** Deleting a template cascade-deletes its `UPCOMING`
instances (and their checklist items) on open days; resolved instances
(`STARTED`/`COMPLETED`/`SKIPPED`) are retained for history with
`template_id = NULL` (`ON DELETE SET NULL`) and checklists preserved. SQLite
treats `NULL`s as distinct, so `UNIQUE(template_id, day_id)` stays safe.

## R4. `EVERY_N_DAYS` + `FROM_COMPLETION` cadence on skip (spec §1.3)

**Problem.** Under a literal reading only completion advances
`next_due_date`; a chore the user keeps consciously skipping re-materializes
every single day forever (the "laundry every 4 days" nagging bug), which
contradicts the user's "every N days" intent.

**Resolution (approved).** An explicit `SKIP_ROUTINE` advances
`next_due_date = local_today + interval_days` (a conscious skip counts as a
cycle and stops the daily nagging); the silent SLEEP cleanup leaves
`next_due_date` unchanged. `FIXED_CADENCE` keeps its own rule (advance on
materialization, phase-preserving across offline gaps).

## R5. `quiet_mode` × alerts flood prevention (spec §2.2)

**Problem.** §2.2 only *suppresses* alert firing during quiet mode. If N
alerts' due times pass while quiet, ending quiet mode emits N simultaneous
`ALERT_DUE` notices — precisely the flood the WAKE re-anchor rule exists to
prevent.

**Resolution (approved).** On `quiet_mode` transitioning `true → false`
(either via `SET_QUIET_MODE` or `SET_SETTING`), enabled alerts clear
`pending_since = null` and re-anchor `next_due_at = now + interval_seconds`
(mirroring the WAKE rule).

## R6. `WIND_DOWN` with null offset — UI grouping, no engine state (spec §1.1)

**Problem.** "surfaced when the user triggers a Wind down cue" specifies no
intent, event or data flow for a user-triggered cue.

**Resolution (approved).** `wake_offset_seconds = null` on a `WIND_DOWN`
template means: no `target_start_at`, no window cue, and the Today view
groups the instance into a "Wind Down" section. No extra engine state or
intent exists for it. `wake_offset_seconds ≥ 0` resolves
`target_start_at = day.started_at + offset` exactly as for `AFTER_WAKE`.

## R7. Local-time resolver on `Clocks` (spec §1.3, §2.2)

**Problem.** WEEKLY weekday evaluation, `CLOCK` anchor resolution and alert
active windows all require local time; v1 is UTC-only.

**Resolution (approved).** The `Clocks` trait gains
`tzo_offset_seconds(t) -> i32` (seconds east of UTC at instant `t`).
`RealClocks` implements it via `chrono::Local`; `SimClocks` carries a fixed
offset (settable, default 0). All persisted timestamps stay UTC; local math
is derived at evaluation time. Materialization uses the local date/weekday
at `day.started_at`. DST two-pass edge: the target instant is recomputed
once with the offset at the anchor and verified against the offset at the
target.

## R8. Trait validity matrix (spec §0.5)

**Problem.** Traits are called "freely mixable" but some combinations are
meaningless or undefined: `on_done = REARM` on a `FOCUS_SLOT` item, and
`FOCUS_SLOT` × `INTERVAL` scheduling, have no semantics (re-arm only exists
for background periodic alerts).

**Resolution (approved).** Enforced at intent level with
`E_INVALID_PAYLOAD`:

| Combination | Valid? |
|---|---|
| `FOCUS_SLOT` + `ONE_OFF`/`WEEKLY`/`EVERY_N_DAYS` + `CLOSE` | yes |
| `FOCUS_SLOT` + `OPEN_ENDED`/`TIMED`/`INSTANT` | yes |
| `FOCUS_SLOT` + `INTERVAL` | **no** (INTERVAL scheduling exists only for background alerts) |
| `on_done = REARM` | **only** for `BACKGROUND + INTERVAL` (`periodic_alert`); `FOCUS_SLOT` always uses `CLOSE` |
| `BACKGROUND` + non-`INSTANT` duration | yes (background timer that never occupies the slot is representable but unused by starter presets) |

The Customize drawer reflects the same matrix (REARM option disabled unless
BACKGROUND + INTERVAL is selected). Documented in `docs/IPC.md`.

## R9. Minor notes adopted without negotiation

1. **Migration mechanics:** SQLite cannot `ALTER` a `CHECK` constraint, so
   nullable `block.planned_seconds` / `obligation.remaining_seconds` use the
   standard table-rebuild inside one transaction (`BEGIN … COMMIT` in the
   migration batch).
2. **`UNIQUE(template_id, day_id)`** on `routine_instance` — idempotency
   insurance for mid-day template creation vs. materialization.
3. **CLOCK routines whose window already passed at WAKE** still materialize
   as `UPCOMING`; the window cue simply never fires (`now` never *enters*
   the window) and SLEEP skips them silently. Shame-free, by design; QA
   should not flag it.
4. **`OVERTIME_STARTED` on SKIP_CLEAN timed blocks** still fires; the pill
   renders it as the calm "soft budget crossed" cue (§2.3). One mechanism,
   two renderings.
5. **`UPDATE_ALERT {enabled:false}` clears `pending_since`** so a stale
   pending notice cannot linger in the snapshot.
6. **Untimed obligations** count as 0 in `stats.total_obligation_minutes`
   and render as an "untimed" chip.
7. **Alerts/routine sweeps run after the block state machine** in the tick,
   so a ping cleared this tick releases held alerts this tick (≤ 1 s).
8. **New setting `hotkey_quick_capture`** (default
   `Ctrl+Shift+Alt+N` / `Cmd+Shift+Alt+N`), joining the 7-chord uniqueness
   check (now 8).
9. **`UPDATE_OBLIGATION`** allows timed↔untimed in both directions
   (`remaining_seconds` null or ≥ 60), replacing the rejected
   `SHRINK_OBLIGATION`-on-untimed path with an explicit assignment dialog.

## Sequencing (approved)

1. Schema v2 + migration (`store.rs`, `model.rs`)
2. Routines (materialization, anchor resolution, intents)
3. Alerts (+ legacy shims)
4. Checklists / queue intents (`CREATE_OBLIGATION`, switch flows, extend)
5. Engine tests green (82 v1 adapted + T57–T70 new)
6. Shell UI (tabs, Add-bar, presets)
7. Docs (`DEVIATIONS.md`, `IPC.md`, `CHANGELOG.md`, `README.md`)
