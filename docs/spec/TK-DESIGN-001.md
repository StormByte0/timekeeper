# Design Specification — Working Name: *Timekeeper*

**Doc ID:** TK-DESIGN-001
**Status:** Draft v1.5.4 (Final — Ready for O1 Spike)
**Audience:** implementer (solo or small team)
**Normative language:** MUST / MUST NOT / SHOULD / MAY follow RFC 2119. Rationale, alternatives considered, and research mapping are deferred to a separate decisions document (`TK-DECISIONS-001`) and are intentionally absent here.

---

## 0. Scope

**0.1 Product definition**
A local, desktop-resident timekeeper that maintains a rolling day, one active focus block at a time, periodic check-in pings, and a capped queue of movable obligations derived from postponed blocks.

**0.2 In scope (v1)**
- Wake / sleep rolling-day lifecycle with daily triage.
- Single active block with count-up timer.
- Configurable pre-warning and periodic check-in ping.
- Postpone → obligation queue with cap, shrink, and drop.
- Idle detection and return-prompt.
- Tray presence, always-on-top pill, non-focus-stealing check-in surface, main window.
- Append-only event log.
- Local persistence, no network dependency.

**0.3 Out of scope (v1)**
Multi-block scheduling and calendars; recurrence; cross-device sync; accounts; circadian phase modeling; health/medication modules beyond an optional single recurring check; adaptive interval inference; analytics dashboards; mobile clients; localization.

**0.4 Platform targets**
Windows 10/11 (primary), macOS 12+ (secondary), Linux (X11/XWayland; Wayland runs in a documented degraded mode where global hotkeys or idle detection are unavailable from the compositor). Single installer per OS.

---

## 1. Terminology

| Term | Definition |
|---|---|
| **Day** | A rolling-day record delimited by explicit wake and sleep events. Not calendar-midnight bound. |
| **Block** | A planned activity with a title, planned duration, and ping interval. At most one block is ACTIVE at a time. |
| **Elapsed** | Live attention time (`elapsed_live`) accumulated while a block is in state `ACTIVE`, including while a ping is outstanding. While `ACTIVE`, `elapsed_live = elapsed_at_heartbeat + mono_delta_uptime(heartbeat_uptime_mono)`; otherwise `elapsed_live = elapsed_seconds`. All consumers (display, remaining, postpone, overtime, property tests) MUST read `elapsed_live`. Excludes `PAUSED` intervals and OS suspend. |
| **Remaining** | `planned_seconds − elapsed_live`, clamped to ≥ 0. |
| **Ping** | A check-in request represented by the `ping_outstanding` flag on an `ACTIVE` block. Not a separate block state. |
| **Pre-warning** | A passive advance cue emitted before a scheduled ping. |
| **Obligation** | A floating item carrying a title and remaining seconds, created when a block is postponed. |
| **Triage** | A mandatory disposition pass over open obligations at day start. |
| **Engine** | The sole process component that writes persistent state. |
| **Surface** | Any UI component: tray, pill, check-in popup, main window, triage view. |
| **Intent** | A command sent from a Surface to the Engine. |
| **Event** | An append-only record of a state change or user action. |

---

## 2. Architecture

**2.1 Process model**
- Single OS process, single executable. Single-instance execution MUST be enforced via OS single-instance IPC (`tauri-plugin-single-instance`) paired with an OS advisory lock (`LockFileEx` on Windows, `flock` on Unix — auto-released by the OS on process death and never deleted on exit). Lock acquisition MUST precede SQLite open and schema migration so a second launch fails fast (surfacing the main window as a user-initiated open) without racing migrations or spawning a second writer.
- The Engine runs on a dedicated background thread/async runtime and owns all persistence.
- Surfaces run in Tauri v2 `WebviewWindow` instances (single cross-platform HTML/CSS/JS frontend for main window, triage, pill, and check-in surface, with thin OS non-activating window-style hooks per §9.2–§9.3 and ADR-030). Main window webview MAY unload on close; Engine MUST remain resident in the tray.
- Engine MUST continue ping scheduling and state accumulation with all webviews unloaded.

**2.2 Sole-writer invariant**
- The Engine MUST be the only component permitted to write to the database.
- Surfaces MUST NOT hold a database handle.
- All state mutation MUST occur through Intents.

**2.3 Communication**
- Surfaces ↔ Engine over in-process IPC (Tauri commands/events or equivalent).
- IPC payloads MUST be JSON-serializable and versioned.
- Intent dispatch MUST be idempotent per `intent_id`.

**2.4 Clock sources**
- The Engine MUST maintain two distinct in-memory monotonic clock abstractions because `std::time::Instant` diverges across OS suspend:
  - **Uptime monotonic** (excludes OS suspend — `QueryUnbiasedInterruptTime` on Windows, `CLOCK_MONOTONIC` on Linux, `mach_absolute_time` on macOS): MUST be used for live `elapsed_live` accumulation (`heartbeat_uptime_mono`) and live pre-threshold rollback deltas (`idle_since_uptime_mono`).
  - **Boottime monotonic** (includes OS suspend — `QueryInterruptTime` on Windows, `CLOCK_BOOTTIME` on Linux, `mach_continuous_time` on macOS): MUST be used for `idle_since_mono`, live `idle_span` across suspend, persisted `last_heartbeat_boottime` (survives process death for monotonic crash recovery), and active ping deadlines.
- Day boundaries, persisted timestamps, crash recovery, and event timestamps MUST use wall clock (UTC); all wall-clock recovery deltas MUST be clamped to `≥ 0`.
- OS suspend intervals MUST NOT accrue to Elapsed.

---

## 3. Data model

All timestamps ISO-8601 UTC. All durations integer seconds. Database MUST use SQLite with WAL enabled.

**3.1 `day`**

| Field | Type | Notes |
|---|---|---|
| id | uuid | PK |
| started_at | timestamp | set on wake |
| ended_at | timestamp | null until sleep |
| status | enum | `OPEN`, `CLOSED` |
| triage_completed_at | timestamp | null until triage pass completes |

Invariant: at most one Day with status `OPEN`.

**3.2 `block`**

| Field | Type | Notes |
|---|---|---|
| id | uuid | PK |
| day_id | uuid | FK → day |
| title | text | 1–120 chars |
| planned_seconds | int | ≥ 60 |
| elapsed_seconds | int | monotonic accumulation |
| ping_interval_seconds | int | 300–7200, default 1500 |
| prewarn_seconds | int | 0–600, default 120 |
| next_ping_at | timestamp | retained during `PENDING_REENTRY`; null when `PAUSED`, `PENDING`, or terminal |
| next_ping_boottime | int | nullable; boottime monotonic seconds paired with `next_ping_at` for clock-jump-immune recovery |
| remaining_ping_seconds | int | nullable; set on entry to `PAUSED`; cleared on entry to `ACTIVE` |
| ping_outstanding | boolean | true only while state = `ACTIVE` |
| ping_emitted_at | timestamp | nullable |
| prewarn_emitted_for_ping_boottime | int | nullable; boottime monotonic token deduplicating pre-warning per scheduled `next_ping_boottime` |
| ping_attempts | int | 0–2 |
| auto_paused | boolean | default false |
| pending_idle_span_seconds | int | nullable; recorded at return before prompt |
| idle_since | timestamp | nullable |
| idle_since_boottime | int | nullable; boottime monotonic seconds paired with `idle_since` for monotonic `PENDING_REENTRY` recovery |
| overtime_started | boolean | default false |
| last_heartbeat_ts | timestamp | nullable; wall UTC updated every heartbeat while `ACTIVE` |
| last_heartbeat_boottime | int | nullable; boottime monotonic seconds updated every heartbeat while `ACTIVE` |
| last_heartbeat_boot_id | text | nullable; OS per-boot UUID (`SYSTEM_BOOT_ENVIRONMENT_INFORMATION.BootIdentifier` via `NtQuerySystemInformation(90)` on Windows — verified in O1, `kern.bootsessionuuid` on macOS, `/proc/sys/kernel/random/boot_id` on Linux) |
| elapsed_at_heartbeat | int | nullable; checkpoint only — live reads MUST use `elapsed_live` |
| state | enum | see §4 |
| created_at / started_at / ended_at | timestamp | |
| postpone_count | int | ≥ 0 |
| source_obligation_id | uuid | nullable FK → obligation |

Invariants:
- At most one Block per Day in state `PENDING`, `ACTIVE`, `PAUSED`, or `PENDING_REENTRY`.
- While state = `ACTIVE`, a periodic heartbeat MUST run at least every `heartbeat_interval_seconds` (default 15, max 30).
- **Atomic heartbeat write order (three explicit cases):**
  1. Determine `live`:
     - *Entry into `ACTIVE`* (`START_BLOCK`, `RESUME`, `CLAIM_IDLE`): `live = elapsed_seconds`.
     - *Periodic tick or graceful `QUIT` while `ACTIVE`*: `live = elapsed_at_heartbeat + mono_delta_uptime(heartbeat_uptime_mono)`.
     - *Rollback stamp* (`IDLE_DETECTED` live rollback): `live = elapsed_seconds` (the already-corrected value — MUST NOT re-derive from the pre-rollback anchor).
  2. Persist `elapsed_seconds = live`, `elapsed_at_heartbeat = live`, `last_heartbeat_ts = now`, `last_heartbeat_boottime = mono_boottime_now`, and `last_heartbeat_boot_id = current_boot_id` atomically.
  3. Re-anchor in-memory `heartbeat_uptime_mono = mono_uptime_now`.
- **Global atomic pairing invariants:**
  - *Ping-deadline triple (`next_ping_at`, `next_ping_boottime`, `next_ping_mono`):* every write scheduling a ping deadline MUST atomically write all three (`now + delay`, `mono_boottime_now + delay`, `mono_boottime_now + delay`); every clear (`PAUSED`, terminal states, `SLEEP`) MUST atomically null all three.
  - *Idle-anchor quadruple (`idle_since`, `idle_since_boottime`, `idle_since_mono`, `idle_since_uptime_mono`):* every write recording idle onset MUST atomically write all four; every clear (sub-threshold return while `ACTIVE`, prompt disposition, `RESUME`, terminal states) MUST atomically clear all four.
- `ping_outstanding` MUST be false unless state = `ACTIVE`.
- **Live elapsed derivation:** While `ACTIVE`, `elapsed_live = elapsed_at_heartbeat + mono_delta_uptime(heartbeat_uptime_mono)`; when not `ACTIVE`, `elapsed_live = elapsed_seconds`. All consumers (display, `remaining_seconds`, postpone, overtime crossing, property tests) MUST read `elapsed_live`; persisted `elapsed_seconds` / `elapsed_at_heartbeat` are checkpoints, never live read sources.
- **In-memory return-prompt quantity (`presence_accumulator`):** In-memory integer seconds (not persisted; presence accrued during an undecided prompt before disposition is lost on crash, explicitly bounded in §14.2). While a return prompt is pending, accumulates `mono_delta_uptime` across segments where observed OS idle is below the debounce threshold; resets to 0 on re-idle; never folded into `elapsed_live` until disposition (`CLAIM_IDLE` or auto-disposition).
- `elapsed_live` is non-decreasing while `ACTIVE` except for `IDLE_DETECTED` rollback corrections, is never negative, and **MAY exceed** `planned_seconds`. On every **live** §4.2 `ACTIVE → PENDING_REENTRY` transition (idle-threshold or OS suspend), `elapsed_seconds` MUST be rolled back from `elapsed_live` by `min(mono_delta_uptime(idle_since_uptime_mono), mono_delta_uptime(heartbeat_uptime_mono))` (clamped to the time actually accrued in the current `ACTIVE` segment so a back-dated re-idle onset cannot subtract unaccrued time, clamped to ≥ 0, resetting `overtime_started = false` if `elapsed_seconds < planned_seconds`) atomically with a rollback heartbeat stamp, so unattended pre-threshold time is neither double-counted on `CLAIM_IDLE` nor retained on `KEEP_PAUSED`. Crash recovery emits `IDLE_DETECTED` (`reason = recovery`) and is **exempt** from rollback because `elapsed_seconds` is already restored to `elapsed_at_heartbeat`.
- `remaining_seconds` is always computed as `max(0, planned_seconds − elapsed_live)` and is never stored as a negative value.

**3.3 `obligation`**

| Field | Type | Notes |
|---|---|---|
| id | uuid | PK |
| title | text | copied from block |
| remaining_seconds | int | > 0 |
| postpone_count | int | incremented on each creation from same lineage |
| state | enum | `FLOATING`, `PARKED`, `SCHEDULED_BLOCK`, `SUPERSEDED`, `DROPPED`, `COMPLETED` |
| triaged_day_id | uuid | nullable FK → day; written by `TRIAGE_DISPOSE`, and on obligation creation (§6.2) when `day.triage_completed_at` is already set |
| created_at | timestamp | |
| resolved_at | timestamp | nullable |

Invariant: count of `FLOATING` obligations MUST NOT exceed `max_floating` (default 5) when creating or promoting obligations; overflow MUST be created as `PARKED`. Lowering `max_floating` below the live `FLOATING` count applies only to future creations/promotions — existing `FLOATING` items remain `FLOATING` and drain naturally without silent parking.

**3.4 `event`**

Append-only. Fields: `id` (autoincrement), `ts`, `type`, `entity_id`, `payload` (JSON).

Required event types: `DAY_STARTED`, `DAY_ENDED`, `BLOCK_CREATED`, `BLOCK_STARTED`, `PING_SCHEDULED`, `PREWARN_EMITTED`, `PING_EMITTED`, `PING_REEMITTED`, `PING_RESPONDED`, `BLOCK_PAUSED`, `BLOCK_RESUMED`, `BLOCK_POSTPONED`, `BLOCK_COMPLETED`, `BLOCK_DROPPED`, `OVERTIME_STARTED`, `OBLIGATION_CREATED`, `OBLIGATION_SCHEDULED`, `OBLIGATION_REVERTED`, `OBLIGATION_SHRUNK`, `OBLIGATION_DROPPED`, `OBLIGATION_PARKED`, `OBLIGATION_PROMOTED`, `OBLIGATION_SUPERSEDED`, `TRIAGE_DISPOSED`, `TRIAGE_COMPLETED`, `TRIAGE_DEFERRED`, `TRIAGE_REOPENED`, `IDLE_DETECTED`, `IDLE_RETURN_PROMPTED`, `RETURN_PROMPT_ANSWERED`, `AUTO_PAUSED`, `SYSTEM_SUSPENDED`, `SYSTEM_RESUMED`, `QUIET_MODE_CHANGED`, `SETTINGS_CHANGED`, `RECURRING_CHECK_DUE`, `RECURRING_CHECK_ACKED`.

**3.5 `settings`**

Key-value. Required keys: `max_floating` (default 5, range 1–10), `default_ping_interval` (default 1500, range 300–7200), `default_prewarn` (default 120, range 0–600), `default_snooze_seconds` (default 300, range 60–1800), `idle_threshold` (default 300, range 60–3600), `idle_autopause` (default 900, range 120–7200), `return_prompt_timeout_seconds` (default 300, range 60–1800), `shrink_target` (default 600, range 60–3600), `min_chunk` (default 60, range 30–600), `reentry_grace_seconds` (default 60, range 0–300), `heartbeat_interval_seconds` (default 15, range 5–30), `quiet_mode` (default false), `triage_defer_reminder_seconds` (default 1800, range 300–7200), `hotkey_dispatch` (array), `hotkey_focus` (string), `hotkey_pill_toggle` (string), `ping_sound`, `tray_behavior`, `pill_opacity` (default 0.9, range 0.2–1.0; tray/hotkey always restores visibility).

Cross-validation invariants (enforced on `SET_SETTING`, rejecting with `E_INVALID_SETTING` or `E_HOTKEY_CONFLICT`): `idle_threshold < idle_autopause`; `default_prewarn < default_ping_interval`; `min_chunk ≤ default_ping_interval`; hotkey bindings MUST NOT collide with each other or fail OS registration.

**3.6 `recurring_check` (OPTIONAL v1 module)**

Fields: `id`, `label`, `interval_seconds` (bounded 900–43200), `next_due_at`, `enabled`, `last_ack_at`. At most one instance MUST be supported; additional instances are out of scope. Behavior: renders as a passive, non-activating notice on the pill/tray; suppressed while no Day is `OPEN` or `settings.quiet_mode = true`; if a block ping is currently outstanding (`ping_outstanding = true`), the recurring check notice MUST wait until the ping clears so the two prompt types never collide (it MAY coexist passively with a return prompt). Enabling during an `OPEN` day initializes `next_due_at = now + interval_seconds`; on `WAKE` while enabled, `next_due_at` re-anchors to `now + interval_seconds` (overnight time does not fire a stale check). `next_due_at` advances on `ACK_RECURRING_CHECK` (`now + interval_seconds`); missed/unacked checks do not stack (at most one pending notice until acked or `SLEEP`).

**3.7 Persisted field & in-memory quantity lifecycle**

| Quantity | Storage | Writer / Trigger | Clock / Derivation | Reset / Crash behavior |
|---|---|---|---|---|
| `elapsed_live` | Derived | Never written directly | `ACTIVE`: `elapsed_at_heartbeat + mono_delta_uptime(heartbeat_uptime_mono)`; else `elapsed_seconds` | Re-derived on every read |
| `elapsed_seconds` / `elapsed_at_heartbeat` | Persisted (`block`) | Heartbeat (entry, periodic/`QUIT`, rollback) | Per 3-case heartbeat rule (§3.2; `QUIT` uses case 2) | Restored from `elapsed_at_heartbeat` on crash |
| `last_heartbeat_ts` / `_boottime` / `_boot_id` | Persisted (`block`) | Heartbeat (entry, periodic/`QUIT`, rollback) | Wall UTC + boottime mono + OS boot UUID | Drives monotonic crash downtime (§11) |
| `heartbeat_uptime_mono` | In-memory | Every heartbeat (step 3) | Uptime monotonic | Re-initialized on entry to `ACTIVE` |
| `idle_since` / `idle_since_boottime` / `idle_since_mono` / `idle_since_uptime_mono` | Persisted (`idle_since`, `idle_since_boottime`) + In-memory (monos) | Debounced idle onset; OS suspend; startup recovery | Wall UTC + boottime mono + uptime mono (atomic quadruple, §3.2) | Cleared atomically on sub-threshold return while `ACTIVE`, prompt disposition, `RESUME`, and terminal states; frozen on return while prompt pending |
| `pending_idle_span_seconds` | Persisted (`block`) | Return/resume handler when composing prompt | Boottime mono delta (wall fallback on reboot) | Cleared on prompt disposition and terminal states; preserved across crash if already recorded at a real return (§11); left null on recovery if no return had occurred |
| `presence_accumulator` | In-memory | Poller during pending return prompt | Accumulated `mono_delta_uptime` while observed idle < debounce | Resets to 0 on re-idle or prompt disposition; undecided presence lost on crash (§14.2) |
| `overtime_started` | Persisted (`block`) | `START_BLOCK`, upward crossing of `planned_seconds`, `IDLE_DETECTED` rollback below `planned_seconds` | Boolean | Preserved across restarts |
| `next_ping_at` / `next_ping_boottime` / `next_ping_mono` | Persisted (`next_ping_at`, `next_ping_boottime`) + In-memory (`next_ping_mono`) | `START_BLOCK`, `STILL_ON_IT`, `SNOOZE`, ping-timeout auto-snooze, `RESUME`, `CLAIM_IDLE`, quiet-mode re-anchor, recovery | Wall UTC backed by boottime monotonic deadline (atomic triple, §3.2) | Cleared atomically on `PAUSED`/terminal; `next_ping_mono` restored from `next_ping_boottime` on same-boot recovery (wall fallback on reboot) |
| `remaining_ping_seconds` | Persisted (`block`) | Entry to `PAUSED` (`PAUSE`, `KEEP_PAUSED`, `AUTO_PAUSED`) | `max(0, next_ping_mono − mono_boottime_now)` on `PAUSE`; `max(0, next_ping_mono − idle_since_mono)` on `KEEP_PAUSED`/`AUTO_PAUSED` (wall fallback post-reboot) | Cleared on `RESUME`/terminal; preserved across crash while `PAUSED` |
| `triaged_day_id` | Persisted (`obligation`) | `TRIAGE_DISPOSE`, and obligation creation (§6.2) when `day.triage_completed_at` is set | FK → `day.id` | Persists across restarts |

---

## 4. Block state machine

**4.1 States**
`PENDING` → `ACTIVE` ⇄ `PAUSED`; `ACTIVE` → `PENDING_REENTRY`; terminal: `COMPLETED`, `POSTPONED`, `DROPPED`. `ping_outstanding` is an orthogonal boolean on `ACTIVE`.

**4.2 Transitions**

*Global rules applying to every row below:* (a) every ping-deadline write/clear obeys the atomic ping-deadline triple invariant (§3.2); (b) every idle-anchor write/clear obeys the atomic idle-anchor quadruple invariant (§3.2); (c) every transition into a terminal state (`COMPLETED`, `POSTPONED`, `DROPPED`) sets `ended_at = now`, clears the ping-deadline triple, clears `remaining_ping_seconds`, clears the idle-anchor quadruple and `pending_idle_span_seconds`, and (when departing `PENDING_REENTRY`) implicitly disclaims any undecided idle span/presence into `disclaimed_absence` (§14.2).

| From | Trigger | To | Side effects |
|---|---|---|---|
| PENDING | `START_BLOCK` | ACTIVE | set `started_at`; `overtime_started = false`; `next_ping_at = now + ping_interval_seconds`; stamp heartbeat; emit `BLOCK_STARTED` |
| PENDING | `DROP` | DROPPED | revert source obligation per §6.10 (`SCHEDULED_BLOCK → FLOATING\|PARKED`, emit `OBLIGATION_REVERTED`) if `source_obligation_id` set; emit `BLOCK_DROPPED` |
| ACTIVE | `elapsed_live` crosses `planned_seconds` | ACTIVE | if `!overtime_started`: set `true`; emit `OVERTIME_STARTED` |
| ACTIVE | ping due (`ping_outstanding = false`) | ACTIVE | `ping_outstanding = true`; `ping_emitted_at = now`; `ping_attempts = 0`; emit `PING_EMITTED` |
| ACTIVE (ping) | `STILL_ON_IT` | ACTIVE | clear ping; `next_ping_at = now + ping_interval_seconds`; emit `PING_RESPONDED` |
| ACTIVE (ping) | `SNOOZE(n)` | ACTIVE | clear ping; `next_ping_at = now + n`; emit `PING_RESPONDED` |
| ACTIVE (ping) | ping timeout (300s) | ACTIVE | if `ping_attempts < 2`: `ping_attempts++`; re-emit `PING_REEMITTED`; else clear ping; `next_ping_at = now + default_snooze_seconds`; emit `PING_RESPONDED` (`auto = true`) |
| ACTIVE | `PAUSE` | PAUSED | if `ping_outstanding`: emit `PING_RESPONDED` (`disposition = pause`); `remaining_ping_seconds = max(0, next_ping_mono − mono_boottime_now)` (wall fallback post-reboot) if set else 0; `next_ping_at = null`; `next_ping_mono = null`; `ping_outstanding = false`; emit `BLOCK_PAUSED` |
| ACTIVE | `POSTPONE` | POSTPONED | if `ping_outstanding`: emit `PING_RESPONDED` (`disposition = postpone`); clear ping; resolve lineage (§6.10); create obligation (§6); emit `BLOCK_POSTPONED` + `OBLIGATION_CREATED` |
| ACTIVE | `COMPLETE` | COMPLETED | if `ping_outstanding`: emit `PING_RESPONDED` (`disposition = complete`); clear ping; resolve source obligation `COMPLETED` (§6.10); emit `BLOCK_COMPLETED` |
| ACTIVE | `DROP` | DROPPED | if `ping_outstanding`: emit `PING_RESPONDED` (`disposition = drop`); clear ping; resolve source obligation `SUPERSEDED` (§6.10); emit `BLOCK_DROPPED` |
| ACTIVE | idle ≥ `idle_threshold` | PENDING_REENTRY | roll back `elapsed_seconds = max(0, elapsed_live − min(mono_delta_uptime(idle_since_uptime_mono), mono_delta_uptime(heartbeat_uptime_mono)))` (reset `overtime_started = false` if `elapsed_seconds < planned_seconds`); stamp rollback heartbeat atomically (case 3: `live = elapsed_seconds`); if `ping_outstanding`: emit `PING_RESPONDED` (`disposition = idle`); retain `next_ping_at`/`next_ping_mono` (pings suppressed by state); `ping_outstanding = false`; emit `IDLE_DETECTED` |
| ACTIVE | OS suspend | PENDING_REENTRY | if `idle_since` set (active idle period per §8.3), roll back `elapsed_seconds = max(0, elapsed_live − min(mono_delta_uptime(idle_since_uptime_mono), mono_delta_uptime(heartbeat_uptime_mono)))` (reset `overtime_started = false` if `elapsed_seconds < planned_seconds`); else set `idle_since = now`, `idle_since_boottime = idle_since_mono = mono_boottime_now`, `idle_since_uptime_mono = mono_uptime_now` and `elapsed_seconds = elapsed_live`; stamp rollback/exit heartbeat atomically (case 3: `live = elapsed_seconds`); if `ping_outstanding`: emit `PING_RESPONDED` (`disposition = suspend`); retain `next_ping_at`/`next_ping_mono`; `ping_outstanding = false`; emit `SYSTEM_SUSPENDED` + `IDLE_DETECTED` |
| PENDING_REENTRY | OS suspend | PENDING_REENTRY or PAUSED | if return prompt is pending, auto-dispose first using accumulated `presence_accumulator` (per timeout/re-idle row below), then route OS suspend through the resulting state (`ACTIVE → PENDING_REENTRY` with fresh anchors, or `PAUSED → PAUSED` no-op); if no prompt is pending, retain all three idle anchors (`idle_since`/`idle_since_boottime`, `idle_since_mono`, `idle_since_uptime_mono`) so idle extends across suspend, and emit `SYSTEM_SUSPENDED` |
| PENDING_REENTRY | idle ≥ `idle_autopause` | PAUSED | `remaining_ping_seconds = max(0, next_ping_mono − idle_since_mono)` (wall fallback `max(0, next_ping_at − idle_since)` only on reboot/missing anchor) if set else 0; `next_ping_at = null`; `next_ping_boottime = null`; `next_ping_mono = null`; `auto_paused = true`; emit `AUTO_PAUSED` |
| PENDING_REENTRY | input returns / OS resume | PENDING_REENTRY or PAUSED | evaluate `span = mono_delta_boottime(idle_since_mono)` (wall fallback `max(0, return_time − idle_since)` only on reboot/missing anchor) **before** composing prompt: if `span > idle_autopause`, transition to `PAUSED` (`auto_paused = true`, `remaining_ping_seconds = max(0, next_ping_mono − idle_since_mono)`, `next_ping_at = null`, `next_ping_boottime = null`, `next_ping_mono = null`, emit `AUTO_PAUSED`) first; record `pending_idle_span_seconds = span`; freeze idle anchors at return, initialize `presence_accumulator = 0` (uptime mono delta while observed idle < debounce, resets to 0 on re-idle); emit `SYSTEM_RESUMED` (if resume) + `IDLE_RETURN_PROMPTED` |
| PENDING_REENTRY | `CLAIM_IDLE` (`pending_idle_span_seconds ≤ idle_autopause`) | ACTIVE | `elapsed_seconds += pending_idle_span_seconds + presence_accumulator`; `rem = max(0, next_ping_mono − mono_boottime_now)`; `delay = max(reentry_grace_seconds, min(rem, ping_interval_seconds))`; `next_ping_at = now + delay`; `next_ping_mono = mono_boottime_now + delay`; clear `pending_idle_span_seconds`, `presence_accumulator`, `idle_since`, and mono anchors; stamp heartbeat; emit `RETURN_PROMPT_ANSWERED` + `BLOCK_RESUMED` |
| PENDING_REENTRY | `KEEP_PAUSED` | PAUSED | `remaining_ping_seconds = max(0, next_ping_mono − idle_since_mono)` (wall fallback `max(0, next_ping_at − idle_since)` post-reboot) if set else 0; `next_ping_at = null`; `next_ping_mono = null`; clear `pending_idle_span_seconds`, `presence_accumulator`, `idle_since`, and mono anchors; emit `RETURN_PROMPT_ANSWERED` + `BLOCK_PAUSED` (`reason = user_choice`) |
| PENDING_REENTRY | `presence_accumulator ≥ return_prompt_timeout_seconds` OR re-idle (`observed_idle ≥ idle_threshold`) while prompt pending | ACTIVE or PAUSED | if `pending_idle_span_seconds ≤ idle_autopause`: auto-`CLAIM_IDLE` (execute full manual `CLAIM_IDLE` side effects: `elapsed_seconds += pending_idle_span_seconds + presence_accumulator`, schedule ping-deadline triple per §4.3 `rem → delay`, clear prompt/anchors, stamp heartbeat, emit `RETURN_PROMPT_ANSWERED(auto = true)` + `BLOCK_RESUMED`; if triggered by re-idle, immediately start fresh idle onset back-dated to `now − observed_idle` / `mono_now − observed_idle`); else auto-`KEEP_PAUSED` (freeze `remaining_ping_seconds` from `next_ping_mono − idle_since_mono`, clear ping-deadline triple and prompt/anchors, emit `RETURN_PROMPT_ANSWERED(auto = true)` + `BLOCK_PAUSED(reason = auto_timeout)`) |
| PENDING_REENTRY | `POSTPONE` | POSTPONED | as postponement |
| PAUSED | OS suspend | PAUSED | no-op (stays `PAUSED`); emit `SYSTEM_SUSPENDED` |
| PAUSED (`auto_paused = true`) | input returns / OS resume | PAUSED | `pending_idle_span_seconds = mono_delta_boottime(idle_since_mono)` (fallback `max(0, return_time − idle_since)` clamped ≥ 0); freeze idle anchors at return, initialize `presence_accumulator = 0`; emit `SYSTEM_RESUMED` (if resume) + `IDLE_RETURN_PROMPTED` |
| PAUSED (`auto_paused = true`) | `KEEP_PAUSED` | PAUSED | `auto_paused = false`; clear `pending_idle_span_seconds`, `presence_accumulator`, `idle_since`, and mono anchors; emit `RETURN_PROMPT_ANSWERED` + `BLOCK_PAUSED` (`reason = user_choice`) |
| PAUSED (`auto_paused = true`) | `presence_accumulator ≥ return_prompt_timeout_seconds` OR re-idle (`observed_idle ≥ idle_threshold`) while prompt pending | PAUSED | `auto_paused = false`; clear `pending_idle_span_seconds`, `presence_accumulator`, `idle_since`, and mono anchors; emit `RETURN_PROMPT_ANSWERED(auto = true)` + `BLOCK_PAUSED` (`reason = auto_timeout`) |
| PAUSED (`auto_paused = true`) | `POSTPONE` | POSTPONED | as postponement; clear `remaining_ping_seconds` |
| PAUSED | `RESUME` | ACTIVE | `rem_ping = remaining_ping_seconds ?? ping_interval_seconds`; `next_ping_at = now + max(reentry_grace_seconds, min(rem_ping, ping_interval_seconds))`; clear `remaining_ping_seconds`, `pending_idle_span_seconds`, `idle_since`, and mono anchors; `auto_paused = false`; stamp heartbeat; emit `BLOCK_RESUMED` |
| PAUSED | `POSTPONE` | POSTPONED | as postponement; clear `remaining_ping_seconds` |
| PAUSED | `COMPLETE` | COMPLETED | resolve lineage (§6.10); clear `remaining_ping_seconds`; emit `BLOCK_COMPLETED` |
| PAUSED | `DROP` | DROPPED | resolve lineage (§6.10); clear `remaining_ping_seconds`; emit `BLOCK_DROPPED` |

**4.3 Re-entry window**
When a block transitions to `ACTIVE` from `PAUSED`, `PENDING_REENTRY`, or `PENDING` (all setting the atomic ping-deadline triple per §3.2):
- From `PAUSED`: `rem_ping = remaining_ping_seconds ?? ping_interval_seconds`; `delay = max(reentry_grace_seconds, min(rem_ping, ping_interval_seconds))`; schedule ping deadline at `+delay`; clear `remaining_ping_seconds`.
- From `PENDING_REENTRY` (`CLAIM_IDLE`): `rem = max(0, next_ping_mono − mono_boottime_now)`; `delay = max(reentry_grace_seconds, min(rem, ping_interval_seconds))`; schedule ping deadline at `+delay`.
- From `PENDING` (`START_BLOCK`): schedule ping deadline at `+ping_interval_seconds`.
- Pre-warning fires at `next_ping_mono − prewarn_seconds` only if `next_ping_mono − prewarn_seconds > mono_boottime_now`; if that deadline is already in the past (e.g. short grace window or `SNOOZE(60)`), the Engine MUST skip the pre-warning for that interval and MUST NOT fire it late.
- Pings MUST be suppressed while the block is in `PENDING_REENTRY` or `PAUSED`.
- `reentry_grace_seconds` default 60, range 0–300.

---

## 5. Ping and pre-warning specification

**5.1 Scheduling**
- `next_ping_at` is a wall-clock UTC timestamp paired with `next_ping_boottime` and backed by `next_ping_mono` (§3.2); `next_ping_mono` is authoritative and drift from wall-clock adjustments MUST NOT move a scheduled ping by more than 1s.
- Pre-warning MUST fire at `next_ping_mono − prewarn_seconds` when `prewarn_seconds > 0`, `next_ping_mono − prewarn_seconds > mono_boottime_now`, and `prewarn_emitted_for_ping_boottime != next_ping_boottime`; if already in the past, skip pre-warning for that interval. On emission, persist `prewarn_emitted_for_ping_boottime = next_ping_boottime` so recovery or clock re-anchoring cannot double-emit.
- Pre-warning MUST NOT require acknowledgement and MUST NOT steal input focus.
- Ping MUST be a discrete, acknowledged cue.

**5.2 Ping surface behavior**
- The check-in surface MUST NOT take keyboard focus on appearance.
- The **primary** disposition mechanism is a click on one of the surface's action controls: `Still on it`, `Snooze`, `Pause`, `Postpone`, `Done`.
- A **dedicated global hotkey chord** MUST be available to dispatch a disposition without focusing the surface. Default dispatch chord on Windows/Linux: `Ctrl+Shift+Alt+1` = Still on it, `Ctrl+Shift+Alt+2` = Snooze, `Ctrl+Shift+Alt+3` = Pause, `Ctrl+Shift+Alt+4` = Postpone, `Ctrl+Shift+Alt+5` = Done (on macOS: `Cmd+Shift+Alt+1..5`). All bindings MUST be configurable and MUST default to enabled. Global hotkeys MUST suppress held-key repeats (via Win32 `MOD_NOREPEAT` or ignoring repeated `Pressed` events until `Released`). `Ctrl+Alt` MUST NOT be the default prefix (AltGr collision on non-US layouts).
- A **separate global hotkey** (`Ctrl+Shift+Alt+Space` on Windows/Linux, `Cmd+Shift+Alt+Space` on macOS by default) MUST focus the check-in surface for keyboard-only use. On Windows, because `WS_EX_NOACTIVATE` blocks keyboard focus, the focus hotkey handler MUST capture the previous foreground HWND, temporarily clear `WS_EX_NOACTIVATE` (`set_focusable(true)`), focus the surface, and on blur or dismissal restore `WS_EX_NOACTIVATE` (`set_focusable(false)`) and return focus to the captured foreground HWND. While the surface has focus, `Enter` = `Still on it`, digit keys `1`–`5` select the corresponding action, and `Esc` dismisses without disposition (equivalent to `Snooze(default_snooze_seconds)`).
- A bare key MUST NOT be bound globally. In particular, `Enter` MUST NOT be bound globally.
- The ping MUST be dismissible without disposition only via `Snooze`, which MUST set a new `next_ping_at`.

**5.3 Interval bounds**
- Per-block `ping_interval_seconds` MUST accept 300–7200. Global default MUST be 1500.
- A developer/test build flag MAY bypass the interval bounds for testing. The flag MUST NOT be enabled in release builds.

**5.4 Timer display**
- The active block timer MUST display count-up `elapsed_live`, refreshing at 1Hz while `ACTIVE` (via 1Hz `BLOCK_UPDATED` ticks or local 1Hz interpolation anchored to the surface's own monotonic receipt time, not wall `as_of_ts`, so wall-clock jumps never shift the displayed timer).
- Remaining time SHOULD be displayed adjacent to elapsed, visually subordinate.
- No countdown animation or audible countdown tick is permitted.
- When `elapsed_live > planned_seconds`, the timer MUST indicate overtime (e.g. `34:10 / 30:00 +`). The overtime indication MUST NOT use alarm styling, color semantics, or sound.
- The pill SHOULD reflect the overtime state visually (e.g. the elapsed segment changes weight, not color).

**5.5 Ping suppression and quiet mode**
Pings and pre-warnings MUST be suppressed while: no Day is OPEN; block state is not ACTIVE; system is idle beyond `idle_threshold`; or `settings.quiet_mode` is true.
- `SET_QUIET_MODE {enabled: true}` emits `QUIET_MODE_CHANGED`, suppresses pings, pre-warnings, and recurring checks, and if `ping_outstanding = true`, clears the ping and emits `PING_RESPONDED` (`disposition = quiet_mode`).
- `SET_QUIET_MODE {enabled: false}` emits `QUIET_MODE_CHANGED`. If a block is `ACTIVE` and `next_ping_mono ≤ mono_boottime_now`, the Engine MUST re-anchor the ping-deadline triple to `+reentry_grace_seconds` rather than firing immediately.

---

## 6. Postpone and obligation queue specification

**6.1 Postpone computation**
`remaining = max(0, planned_seconds − elapsed_live)`.
If `remaining < min_chunk` (default 60s), the Engine MUST treat the postpone as a `DROPPED` transition and MUST NOT create an obligation. When `remaining < min_chunk`, UI postpone controls SHOULD indicate that postponing will drop the block (consistent with ADR-020).

**6.2 Obligation creation**
- Title copied from block.
- `postpone_count` = source block's `postpone_count + 1`.
- State `FLOATING` if floating count < `max_floating`, else `PARKED`.
- If `day.triage_completed_at` is already set for the current Day, stamp `triaged_day_id = current_day.id` on creation so mid-day postpones never re-close the triage gate (§6.8).
- If the source block has `source_obligation_id`, that source obligation MUST transition to `SUPERSEDED` with `resolved_at = now`, and emit `OBLIGATION_SUPERSEDED`.

**6.3 Floating queue cap**
`max_floating` default 5. Configurable 1–10. Surfaces MUST NOT display `PARKED` items in the primary obligation view; `PARKED` items are accessible only via an explicit secondary view and the triage pass.

**No automatic promotion occurs.** A PARKED obligation re-enters FLOATING only via an explicit `PROMOTE_OBLIGATION` intent, which MUST be rejected with `E_CAP_REACHED` if the floating count is already at `max_floating`. Triage `Keep` does not change state; triage is a disposition pass, not a promotion pass. To surface a PARKED item in the primary obligation view, the user MUST promote it explicitly from the secondary view.

**6.4 Scheduling an obligation**
An obligation MUST only become a Block through an explicit user intent. The Engine MUST NOT auto-schedule obligations. `SCHEDULE_OBLIGATION(id)` creates a new Block with `planned_seconds = remaining_seconds`, `source_obligation_id = id`, `postpone_count = obligation.postpone_count`, inherits `ping_interval_seconds` from defaults, marks the obligation `SCHEDULED_BLOCK`, and emits `OBLIGATION_SCHEDULED`.

**6.5 Shrink**
`SHRINK_OBLIGATION(id, seconds)` sets `remaining_seconds` to the provided value, bounded to `[min(min_chunk, current), current]`. Default shrink target 600s.

**6.6 Drop**
`DROP_OBLIGATION(id)` sets state `DROPPED` and records `resolved_at`. No confirmation dialog is permitted for drop.

**6.7 Repetition signal**
When `postpone_count ≥ 4`, the obligation view MUST display a non-blocking affordance offering `Shrink` and `Drop`. This affordance MUST NOT appear as an error or warning.

**6.8 Day-start triage**
- On `WAKE`: if any obligation is `FLOATING` or `PARKED`, triage is required. If none, the Engine MUST stamp `triage_completed_at = now` and emit `TRIAGE_COMPLETED` with `reason = empty`.
- While triage is required and not deferred, `CREATE_BLOCK`, `START_BLOCK`, and `SCHEDULE_OBLIGATION` MUST be rejected with `E_TRIAGE_REQUIRED`.
- Each open obligation MUST receive exactly one disposition: `keep`, `shrink` (`seconds?`, default `shrink_target`), `drop`, or `promote` (only for `PARKED` and only when floating count < `max_floating`). `keep` leaves `state` unchanged. Every `TRIAGE_DISPOSE` MUST persist `obligation.triaged_day_id = current_day.id` and emit `TRIAGE_DISPOSED`. A second `TRIAGE_DISPOSE` for an obligation whose `triaged_day_id == current_day.id` MUST be rejected with `E_PRECONDITION_FAILED`. Triage is evaluated once per Day: when zero `FLOATING`/`PARKED` obligations have `triaged_day_id != current_day.id`, the Engine stamps `triage_completed_at = now` and emits `TRIAGE_COMPLETED`. Once `day.triage_completed_at` is set, the triage gate is permanently satisfied for that Day; obligations created mid-day after `triage_completed_at` (e.g. via `POSTPONE`) MUST be stamped with `triaged_day_id = current_day.id` on creation and MUST NOT re-close the gate.
- `DEFER_TRIAGE` MAY be used once per Day. It emits `TRIAGE_DEFERRED` and temporarily opens the gate; triage remains required. After `triage_defer_reminder_seconds` or on the next user-initiated main-window open (whichever is first), the Engine emits `TRIAGE_REOPENED`. Engine-initiated `TRIAGE_REOPENED` MUST NOT force-open or focus the main window — it updates tray/pill badge state only. The blocking triage modal appears only on user-initiated main-window open, and MUST NOT obstruct controls for an already-`ACTIVE` block (modal presentation is held while a block is `ACTIVE` unless the user explicitly opens triage). Deferral does not count as completion.
- `TRIAGE_REOPENED` MUST re-close the triage gate: `CREATE_BLOCK`, `START_BLOCK`, and `SCHEDULE_OBLIGATION` MUST be rejected with `E_TRIAGE_REQUIRED` until triage completes or the second `DEFER_TRIAGE` returns `E_TRIAGE_DEFERRED_LIMIT`.
- Triage completion MUST be recorded with `triage_completed_at` and `TRIAGE_COMPLETED`.
- `TRIAGE_DISPOSE` with `action = promote` MUST emit `OBLIGATION_PROMOTED` and transition the obligation to `FLOATING`.

**6.9 Day end**
On `SLEEP` intent, all `FLOATING` obligations MUST remain `FLOATING` and be presented at next triage. No automatic deletion, shrinking, or promotion is permitted.

**6.10 Obligation lineage resolution**
When a block with `source_obligation_id` reaches a terminal state:
- From `PENDING` (`DROP` or `SLEEP`): source obligation MUST revert (`SCHEDULED_BLOCK → FLOATING` if floating count < `max_floating`, else `PARKED`), `resolved_at` remains null, and emit `OBLIGATION_REVERTED`.
- From `ACTIVE`, `PAUSED`, or `PENDING_REENTRY`: `COMPLETED` → source obligation `COMPLETED`, `resolved_at = now`; `DROPPED` → source obligation `SUPERSEDED`, `resolved_at = now`; `POSTPONED` → source obligation `SUPERSEDED`, `resolved_at = now`, and the newly created obligation inherits `postpone_count + 1`.

---

## 7. Rolling day specification

**7.1 Lifecycle**
- No Day exists at first launch. The UI MUST present a `Wake` action.
- `WAKE` creates a Day with status `OPEN`, sets `started_at`, and triggers triage if required.
- `SLEEP` sets `ended_at`, status `CLOSED`, and resolves every non-terminal block: `PENDING` → `DROPPED` (emit `BLOCK_DROPPED` and revert any `source_obligation_id` per §6.10); `ACTIVE` (including ping outstanding), `PAUSED`, or `PENDING_REENTRY` → `POSTPONED` if `remaining ≥ min_chunk`, else `DROPPED`; resolve lineage per §6.10. Clear ping scheduling.
- A new Day MUST NOT be creatable while one is `OPEN`.

**7.2 Day boundary semantics**
- The Day is not tied to calendar midnight. No automatic reset occurs at midnight.
- If the Engine is running past 24h since `started_at`, the tray MUST display the elapsed day duration.

**7.3 Day stats (display only)**
`OPEN` day SHOULD expose: day elapsed, blocks completed, blocks postponed, obligations floating, total obligation minutes. Values MUST derive from the event log or persisted fields; no inference.

---

## 8. Idle detection specification

**8.1 Inputs**
OS-level idle seconds (last input device activity). Polling interval ≤ 5s.

**8.2 Thresholds**
- `idle_debounce_seconds` = 5s (normative constant: `observed_idle < 5s` counts as present; `observed_idle ≥ 5s` begins an idle onset).
- `idle_threshold` default 300s (range 60–3600).
- `idle_autopause` default 900s (range 120–7200).

**8.3 Behavior**
- The Engine MUST track `idle_since` (UTC) and `idle_since_boottime` (persisted boottime monotonic) alongside in-memory monotonic anchors (`idle_since_mono` boottime, `idle_since_uptime_mono` uptime), set together on debounced idle onset (`observed_idle ≥ idle_debounce_seconds`).
- Whenever `observed_idle < idle_debounce_seconds` while the block is `ACTIVE` (sub-threshold return), the Engine MUST clear `idle_since`, `idle_since_boottime`, `idle_since_mono`, and `idle_since_uptime_mono` to `null` so a later OS suspend cannot roll back genuine work.
- While a return prompt is pending, a brief input pause (`idle_debounce_seconds ≤ observed_idle < idle_threshold`) simply pauses `presence_accumulator` without auto-disposing. **Re-idle while a return prompt is pending** is defined strictly as `observed_idle ≥ idle_threshold`, which triggers immediate auto-disposition per §4.2.
- The Engine MUST record `idle_span = mono_delta_boottime(idle_since_mono)` (wall fallback `max(0, return_time − idle_since)` only on OS reboot or missing persisted boottime anchor) at the moment the returning input/resume event is processed, **before** the idle counter resets.
- On return while the block is in `PENDING_REENTRY` or `auto_paused`, the Engine MUST present the return prompt showing `idle_span`.
- Return prompt MUST offer: `Count idle as active` (only when `idle_span ≤ idle_autopause`), `Keep paused`, `Postpone`.
- When `idle_span > idle_autopause` (i.e. the block was auto-paused), `Count idle as active` MUST NOT be offered.
- `idle_span` MUST NOT be added to elapsed unless `CLAIM_IDLE` (manual or auto-timeout/re-idle per §4.2) fires.
- The claim window is therefore: **between `idle_threshold` and `idle_autopause` (default 5–15 min), the user may claim the idle as active; past `idle_autopause`, they may not.**
- If the block is in `PENDING_REENTRY` and idle continues past `idle_autopause`, the Engine MUST transition to `PAUSED` with `auto_paused = true` and emit `AUTO_PAUSED`.
- On return while in `PAUSED` with `auto_paused = true`, the Engine MUST present the return prompt with `idle_span = mono_delta_boottime(idle_since_mono)` (wall fallback `max(0, return_time − idle_since)` only on reboot/missing anchor) recorded before the counter resets. `Count idle as active` MUST NOT be offered.
- `CLAIM_IDLE` MUST be rejected with `E_IDLE_NOT_CLAIMABLE` if `pending_idle_span_seconds > idle_autopause`.

---

## 9. Surfaces

**9.1 Tray**
- Tray icon MUST be present for the lifetime of the Engine.
- Tray MUST expose: current state (day open/closed, block state), quick actions (`Wake`, `Sleep`, `Pause`, `Resume` when paused, `Postpone`, `Open main window`), and quit.
- Tray MUST indicate an outstanding ping or reopened triage via distinct icon/badge states.

**9.2 Always-on-top pill**
- Borderless, draggable, always-on-top window.
- MUST display: block title, count-up `elapsed_live`, remaining until next ping, and inline `Pause` (or `Resume` when paused) and `Postpone` controls. When `PAUSED`, displays frozen `elapsed_live` and frozen `remaining_ping_seconds`; when `PENDING_REENTRY`, displays rolled-back `elapsed_live` and a return-pending indicator without a ticking countdown.
- MUST be showable/hideable from tray and a configurable global hotkey (`settings.hotkey_pill_toggle`).
- Opacity MUST be user-configurable in `settings.pill_opacity`.
- Pill MUST NOT accept keyboard focus except when its controls are explicitly clicked or focused via hotkey.
- The pill MAY indicate overtime state per §5.4.
- The pill MUST be rendered as a Tauri v2 `WebviewWindow` (`focusable = false`) with thin OS non-activating window-style hooks (`WS_EX_NOACTIVATE` + `WM_MOUSEACTIVATE` handling on Windows; `NSPanel` `.nonactivatingPanel` on macOS).

**9.3 Check-in and return-prompt surface**
- Small, transient window anchored near tray or configured corner. Reused for both block pings and idle return prompts (mutually exclusive by state) with distinct layouts.
- MUST NOT steal focus on appearance.
- Dispositions per §5.2 for pings (click, or configured global hotkey). For return prompts, the §5.2 focus hotkey targets the pending return prompt; while focused, `1` = `Count idle as active` (if offered), `2` = `Keep paused`, `3` = `Postpone`, and `Enter` or `Esc` dismisses focus without disposition (no accidental claim/pause; prompt remains pending until answered or `return_prompt_timeout_seconds`).
- Auto-dismiss after response timeout per §4.2.
- If the check-in surface cannot be shown (display removed, session locked), the Engine MUST fall back to an OS notification with actionable buttons via `tauri-plugin-notification` (v2.6.0+, `registerActionTypes` + `onAction` in packaged builds); where interactive toast actions are unavailable (e.g. unpackaged dev builds or Wayland degraded mode), fall back to a passive OS notification and re-attempt the check-in surface on next unlock.
- Rendered as a Tauri v2 `WebviewWindow` using the same thin OS non-activating window-style hooks as §9.2, with §5.2's focus-hotkey `WS_EX_NOACTIVATE` toggle and previous-foreground-HWND restore on Windows.

**9.4 Main window**
- Tabs: `Today` (day state, active block, floating obligations), `History` (event log view), `Settings`.
- `Today` MUST show the active block, floating obligation count, and remaining minutes of each floating obligation.
- `History` MUST present chronological events with type filtering. No charts in v1.

**9.5 Triage view**
- Blocking modal within main window.
- One obligation per row with `Keep`, `Shrink`, `Drop` controls and a remaining-minutes display.
- Rows MUST include `PARKED` obligations with a `Promote` action when floating count < `max_floating`.
- After dispositions, if floating count < `max_floating` and `PARKED` items remain, the triage view MUST show a non-blocking `Promote` affordance. `Keep` MUST NOT auto-promote (ADR-022 remains in force).
- When no block is `ACTIVE`, completion (or deferral) is required before block-creation and obligation-scheduling controls in `Today` become interactive. While a block is `ACTIVE`, the triage modal MUST be held (per §6.8) and `Today`'s active-block controls MUST remain interactive; only new block/obligation-scheduling affordances remain gated.

---

## 10. IPC contract

Every intent MUST be dispatched in an envelope `{intent_id: uuid, name: string, payload: object, ts: timestamp}`. The Engine MUST deduplicate by `intent_id` for a window of at least 60 seconds and MUST return `E_IDEMPOTENT_REPLAY` on a duplicate.

**10.1 Intents (Surface → Engine)**

| Intent | Payload | Preconditions |
|---|---|---|
| `WAKE` | `{}` | no OPEN day |
| `SLEEP` | `{}` | OPEN day |
| `CREATE_BLOCK` | `{title, planned_seconds, ping_interval_seconds?, prewarn_seconds?}` | OPEN day; no block in PENDING/ACTIVE/PAUSED/PENDING_REENTRY; triage gate satisfied (§6.8); resolved `prewarn_seconds` < resolved `ping_interval_seconds` (after applying defaults from `settings`) |
| `START_BLOCK` | `{block_id}` | block PENDING; triage gate satisfied (§6.8) |
| `PAUSE` | `{}` | block ACTIVE (ping outstanding or not) |
| `RESUME` | `{}` | block PAUSED |
| `CLAIM_IDLE` | `{}` | block PENDING_REENTRY and `pending_idle_span_seconds ≤ idle_autopause` |
| `KEEP_PAUSED` | `{}` | block PENDING_REENTRY, or block PAUSED with `auto_paused = true` |
| `COMPLETE` | `{}` | block ACTIVE or PAUSED |
| `DROP` | `{}` | block PENDING, ACTIVE, or PAUSED |
| `POSTPONE` | `{}` | block ACTIVE, PAUSED, or PENDING_REENTRY |
| `SNOOZE` | `{seconds}` | block ACTIVE with `ping_outstanding = true`; `seconds` bounded to 60–1800 |
| `STILL_ON_IT` | `{}` | block ACTIVE with `ping_outstanding = true` |
| `SCHEDULE_OBLIGATION` | `{obligation_id}` | obligation FLOATING or PARKED; no block in PENDING/ACTIVE/PAUSED/PENDING_REENTRY; triage gate satisfied (§6.8) |
| `SHRINK_OBLIGATION` | `{obligation_id, seconds}` | obligation FLOATING or PARKED |
| `DROP_OBLIGATION` | `{obligation_id}` | obligation FLOATING or PARKED |
| `PROMOTE_OBLIGATION` | `{obligation_id}` | obligation PARKED, floating count < `max_floating` |
| `TRIAGE_DISPOSE` | `{obligation_id, action, seconds?}` | triage open; `obligation.triaged_day_id != current_day.id`; `action` ∈ `keep\|shrink\|drop\|promote`; for `shrink`, omitted `seconds` defaults to `shrink_target` clamped to `[min(min_chunk, current), current]`, while explicit `seconds` outside that range is rejected with `E_PRECONDITION_FAILED` |
| `DEFER_TRIAGE` | `{}` | triage open, not previously deferred this day |
| `SET_QUIET_MODE` | `{enabled: boolean}` | — |
| `SET_RECURRING_CHECK` | `{enabled, label?, interval_seconds?}` | `interval_seconds` bounded 900–43200 |
| `ACK_RECURRING_CHECK` | `{}` | recurring check enabled |
| `SET_SETTING` | `{key, value}` | cross-validation per §3.5 (`E_INVALID_SETTING` / `E_HOTKEY_CONFLICT`); emits `SETTINGS_CHANGED` |
| `SHOW_SURFACE` | `{surface}` | — |
| `HIDE_SURFACE` | `{surface}` | — |
| `QUIT` | `{}` | stamps final heartbeat if block `ACTIVE` before clean exit |

**10.2 Events (Engine → Surface)**

`STATE_SNAPSHOT`, `BLOCK_UPDATED`, `OVERTIME_STARTED`, `PING_EMITTED`, `PING_REEMITTED`, `PING_RESPONDED`, `PREWARN_EMITTED`, `IDLE_DETECTED`, `IDLE_RETURN_PROMPTED`, `RETURN_PROMPT_REQUIRED`, `SYSTEM_SUSPENDED`, `SYSTEM_RESUMED`, `TRIAGE_REQUIRED`, `TRIAGE_DISPOSED`, `TRIAGE_DEFERRED`, `TRIAGE_REOPENED`, `OBLIGATION_UPDATED`, `OBLIGATION_SCHEDULED`, `OBLIGATION_REVERTED`, `OBLIGATION_PROMOTED`, `OBLIGATION_SUPERSEDED`, `DAY_UPDATED`, `QUIET_MODE_CHANGED`, `SETTINGS_CHANGED`, `RECURRING_CHECK_DUE`, `ERROR`.

**10.3 Snapshot and live updates**
On any Surface connect, the Engine MUST emit `STATE_SNAPSHOT` containing the current Day, active Block (including computed `elapsed_live`, `remaining_seconds`, and `as_of_ts` anchor so surfaces never render a stale checkpoint), floating obligation summaries, and outstanding ping or pending return prompt if any. `BLOCK_UPDATED` MUST include computed `elapsed_live` and `remaining_seconds`. While a block is `ACTIVE`, surfaces render at 1Hz per §5.4.

**10.4 Error codes**
`E_INVALID_STATE`, `E_PRECONDITION_FAILED`, `E_NOT_FOUND`, `E_TRIAGE_REQUIRED`, `E_TRIAGE_DEFERRED_LIMIT`, `E_CAP_REACHED`, `E_IDLE_NOT_CLAIMABLE`, `E_INVALID_SETTING`, `E_HOTKEY_CONFLICT`, `E_IDEMPOTENT_REPLAY`.

`E_IDEMPOTENT_REPLAY` MUST be treated by Surfaces as **success-equivalent** (a confirmed no-op), never surfaced as a user-facing error.

---

## 11. Persistence and recovery

- SQLite WAL (`rusqlite` bundled); `synchronous=FULL` for event and state-transition commits (satisfying §12's power-loss durability guarantee at this write rate); `synchronous=NORMAL` is acceptable for periodic heartbeat updates and sub-threshold idle-onset anchor writes (loss ≤ one interval is already the tolerance); `busy_timeout` configured; best-effort `wal_checkpoint(TRUNCATE)` on Day transitions (non-fatal on `SQLITE_BUSY`).
- Intent deduplication (`intent_id` with ≥ 60s window) MUST be persisted in a lightweight `intent_dedup` table (pruned periodically) so a crash between commit and IPC ack cannot double-apply a retried intent.
- On graceful `QUIT`, if a block is `ACTIVE`, the Engine MUST stamp a final heartbeat using case 2 (`live = elapsed_live`, persisting `elapsed_seconds = elapsed_at_heartbeat = live`, `last_heartbeat_ts`, `last_heartbeat_boottime`, `last_heartbeat_boot_id`) before exiting so clean restarts lose 0s of elapsed.
- On startup, the Engine MUST reconstruct: any OPEN day, active/paused/pending-reentry block with elapsed, outstanding ping, floating obligations, and restore in-memory `next_ping_mono` whenever `next_ping_at` is present (using `next_ping_boottime` directly when `current_boot_id == last_heartbeat_boot_id` and `mono_boottime_now ≥ last_heartbeat_boottime`; falling back to `mono_boottime_now + max(0, next_ping_at − now)` only on OS reboot or missing anchor).
- **Monotonic downtime calculation (boot-ID guarded):** compare `current_boot_id` against persisted `last_heartbeat_boot_id`. If they match and `mono_boottime_now ≥ last_heartbeat_boottime` (same boot session — completely immune to NTP/wall-clock jumps), compute `downtime = mono_boottime_now − last_heartbeat_boottime`. Otherwise (OS reboot or missing boot ID; `mono_boottime_now < last_heartbeat_boottime` corroborates reboot), fall back to `downtime = max(0, now − last_heartbeat_ts)` (fallback `max(0, now − started_at)` if null).
- On startup, for a block found in `ACTIVE`: compute `downtime` as above. Restore `elapsed_seconds = elapsed_at_heartbeat` (fallback 0). Set `idle_since = last_heartbeat_ts` (fallback `started_at`), `idle_since_boottime = last_heartbeat_boottime`, and `idle_since_mono = mono_boottime_now − downtime`. If `downtime ≤ idle_autopause`, place the block in `PENDING_REENTRY` and emit `IDLE_DETECTED` (`reason = recovery`, exempt from rollback). If `downtime > idle_autopause`, compute `remaining_ping_seconds = max(0, next_ping_mono − idle_since_mono)` (wall fallback `max(0, next_ping_at − idle_since)` only on reboot/missing anchor) if set else 0, clear the ping-deadline triple, place the block in `PAUSED` with `auto_paused = true`, and emit `AUTO_PAUSED`. Idle accrual during downtime MUST NOT be added to elapsed in either case.
- On startup, for a block found in `PENDING_REENTRY`:
  - First, initialize `idle_since_mono` in **all** branches: if `current_boot_id == last_heartbeat_boot_id`, `idle_since_boottime` is present, and `mono_boottime_now ≥ idle_since_boottime`, set `idle_since_mono = idle_since_boottime`; otherwise fall back to `idle_since_mono = mono_boottime_now − max(0, now − idle_since)` (fallback `last_heartbeat_ts`).
  - If `pending_idle_span_seconds` is **already persisted** (the user had returned before the crash and a return prompt was pending): preserve `pending_idle_span_seconds` for claim eligibility (so a crash during presence cannot revoke an already-earned claim window; only the in-memory `presence_accumulator` is lost), keep `PENDING_REENTRY`, and re-emit `IDLE_RETURN_PROMPTED` on presence.
  - Otherwise (`pending_idle_span_seconds` is null — no return had occurred before the crash): compute `total_idle = mono_boottime_now − idle_since_mono`. If `total_idle ≤ idle_autopause`, keep `PENDING_REENTRY` and emit `IDLE_DETECTED` (`reason = recovery`, exempt from rollback) — do **not** record a stale `pending_idle_span_seconds` until presence is confirmed. If `total_idle > idle_autopause`, transition to `PAUSED` (`auto_paused = true`, `remaining_ping_seconds = max(0, next_ping_mono − idle_since_mono)` with wall fallback on reboot, clear ping-deadline triple) and emit `AUTO_PAUSED`.
- On startup, a block found in `PAUSED` MUST be restored with `remaining_ping_seconds` preserved (if present). Heartbeat staleness is not evaluated for `PAUSED` blocks. If `auto_paused = true`: preserve `pending_idle_span_seconds` if already persisted, and otherwise initialize `idle_since_mono` from `idle_since_boottime` (boot-ID guarded, wall fallback on reboot) so the presence check below has a valid anchor.
- Immediately after restoring a block into `PENDING_REENTRY` or `PAUSED (auto_paused = true)` at startup, the Engine MUST evaluate current OS idle: if observed idle is already below the debounce threshold (user is actively present at launch), immediately run the normal return path (or re-present the prompt using the preserved `pending_idle_span_seconds`) rather than waiting for an idle→active edge.
- The event log MUST be append-only; no update or delete operations are permitted on `event` rows.
- Schema version MUST be stored and migrations MUST be forward-only.

---

## 12. Non-functional requirements

| Requirement | Target |
|---|---|
| Resident memory | Measured as **private working set** (Windows) / RSS (macOS/Linux), asserting `msedgewebview2.exe` helper processes are terminated when all webviews are unloaded. Engine process (Rust) with all webviews unloaded: ≤ 25 MB. Total resident memory with main window unloaded and `WebviewWindow` pill visible: ≤ 120 MB. |
| Idle CPU with no active block | ≤ 0.3% of one core |
| Active CPU while block ACTIVE (timer running) | ≤ 1% of one core |
| Ping scheduling jitter | ≤ 1 s |
| Startup to tray-ready | ≤ 1.5 s |
| Database size after 1 year of typical use | ≤ 50 MB |
| Network access | None in v1; app MUST function fully offline |
| Telemetry | None in v1 |
| Crash recovery | No data loss for committed events (including power loss via WAL `synchronous=FULL`); no double-ping on recovery |
| Accessibility | All surfaces keyboard-navigable and exposed to OS assistive tech via semantic HTML/ARIA in the Tauri webview (UIA on Windows, NSAccessibility on macOS, AT-SPI on Linux); check-in surface operable without mouse via configured global hotkeys, with a two-step focus-then-key path for keyboard-only use. |

---

## 13. Edge cases and failure modes

1. **Two pings overlap** — MUST NOT occur; Engine MUST NOT emit a ping while one is outstanding.
2. **System suspend during ACTIVE** — handled via explicit OS suspend/resume events (`WM_POWERBROADCAST` on Windows, `IOKit` on macOS, `logind` on Linux), not monotonic-clock assumptions alone. Suspend routes through `PENDING_REENTRY` (`idle_since = suspend_time`), excluding suspend duration from elapsed; on resume, `idle_span` includes suspend duration and any overdue ping is clamped by `reentry_grace_seconds` rather than firing immediately on lid-open.
3. **Wall-clock jump (DST, manual change)** — monotonic elapsed and `next_ping_mono` are unaffected; `next_ping_mono` is authoritative and display `next_ping_at` is derived/updated from it within 1s.
4. **Ping emitted while screen locked** — fall back per §9.3.
5. **Postpone with remaining < min_chunk** — treated as DROP per §6.1.
6. **Floating cap reached** — new obligation created as PARKED, not rejected.
7. **Day closed with an active block** — block transitions to POSTPONED (or DROPPED) and obligation created before Day closes.
8. **Triage deferred twice** — second deferral MUST NOT be accepted; `E_TRIAGE_DEFERRED_LIMIT`.
9. **Schedule obligation while another block is active** — rejected with `E_PRECONDITION_FAILED`.
10. **Duplicate intent delivery** — same `intent_id` MUST return `E_IDEMPOTENT_REPLAY` without state change.
11. **Database write failure** — Engine MUST surface `ERROR` to connected surfaces and retry on next intent; no silent data loss.
12. **Multiple displays removed/added** — pill and check-in surface MUST reposition to a remaining display within 2s.
13. **Crash with heartbeat** — block ACTIVE 20 min, no events, kill, restart 5s later → downtime ≈ 5s + ≤ heartbeat interval; `PENDING_REENTRY`; elapsed preserved within heartbeat interval.
14. **Idle crosses autopause while in `PENDING_REENTRY`** — transitions to `PAUSED` with `auto_paused = true`; claim rejected.
15. **`SLEEP` with a `PENDING` block** — block `DROPPED`; no *new* obligation is created, and any `source_obligation_id` reverts per §6.10.
16. **Return prompt claim after auto-pause** — `CLAIM_IDLE` returns `E_IDLE_NOT_CLAIMABLE`.
17. **`SCHEDULE_OBLIGATION` lineage** — `postpone_count` copied and source obligation marked `SCHEDULED_BLOCK`; terminal resolution marks it `COMPLETED`/`SUPERSEDED`, or reverts it to `FLOATING`/`PARKED` if dropped/slept while `PENDING` (§6.10).

---

## 14. MVP acceptance criteria

The v1 build is accepted when all of the following are demonstrable:

1. A Day can be started and ended; no second Day can be started while one is OPEN.
2. A block with `planned_seconds = 900`, `ping_interval_seconds = 300`, `prewarn_seconds = 60` produces a pre-warning at 240s, a ping at 300s, a pre-warning at 540s, and a ping at 600s of elapsed. (A developer/test build flag MAY bypass §5.3 bounds for testing; the flag MUST NOT ship in release builds.)
3. The check-in surface appears without stealing keyboard focus; clicking `Still on it` on the surface, or pressing the configured `Still-on-it` hotkey chord, schedules the next ping.
4. `Postpone` on a block with 400s remaining creates a FLOATING obligation with `remaining_seconds = 400`, and the block moves to POSTPONED.
5. `Postpone` on a block with 40s remaining (`< min_chunk`) transitions the block to DROPPED and creates no obligation.
6. With `max_floating = 5`, a sixth postpone creates a PARKED obligation and no FLOATING obligation above the cap exists.
7. `SHRINK_OBLIGATION` to 600s updates remaining to 600 and records an `OBLIGATION_SHRUNK` event.
8. Killing the process while a block is ACTIVE and restarting places the block in `PENDING_REENTRY` if `downtime ≤ idle_autopause`, or `PAUSED` with `auto_paused = true` if `downtime > idle_autopause`, where `downtime` is computed per §11's boot-ID-guarded monotonic rule. No elapsed accrual for downtime.
9. Simulated OS idle of 300s transitions the block to `PENDING_REENTRY` and suppresses further pings; idle of 900s auto-pauses with an `AUTO_PAUSED` event.
10. Day-start triage blocks starting a new block until all open obligations receive a disposition or a single deferral is used.
11. All surfaces render correctly with the main window webview unloaded and the Engine resident in the tray.
12. Engine process (Rust) with all webviews unloaded is ≤ 25 MB, and total resident memory with main window unloaded and the `WebviewWindow` pill visible is ≤ 120 MB, measured after 10 minutes of active use.
13. Full session with no network connectivity completes without error.
14. While ACTIVE, `last_heartbeat_ts` is updated at least every `heartbeat_interval_seconds`.
15. `WAKE` with zero obligations stamps `triage_completed_at` and allows `CREATE_BLOCK` immediately.

### 14.1 Regression tests

| ID | Test | Covers |
|---|---|---|
| T1 | Idle from t=0 to 301s → `PENDING_REENTRY` (elapsed rolled back by 301s to 0); return at t=600s → prompt offers `Count idle as active`; `CLAIM_IDLE` sets total `elapsed_seconds = 600` (no double-count). | P1 / v1.3 |
| T2 | Idle to 901s → auto-PAUSED; return at 1200s → prompt does **not** offer `Count idle as active`. | P1 |
| T3 | Idle to 600s → return → prompt shows `idle_span = 600`, not `0`. | P1 |
| T4 | Block with planned 60s, elapsed reaches 65s → timer shows 65s (does not clamp), `OVERTIME_STARTED` emitted once per upward crossing (no second emission at 70s). | P2 / v1.3.1 |
| T5 | Block at elapsed 65s / planned 60s → `POSTPONE` → block is DROPPED, no obligation created. | P2 + §6.1 |
| T6 | Click `Still on it` on the check-in surface → next ping scheduled; focus is not stolen from the foreground window. | P3 |
| T7 | Dispatch the configured `Still-on-it` hotkey while another app has focus → next ping scheduled; the foreground app receives no keystroke. Dispatch the focus hotkey, press `Enter` → next ping scheduled, `WS_EX_NOACTIVATE` restored, and focus returned to the previous foreground app. | P3 / v1.4.1 |
| T8 | AC #2 sequence with 900/300/60: prewarn @ 240s, ping @ 300s, prewarn @ 540s, ping @ 600s. | P4 |
| T9 | AC #4 with 400s remaining → FLOATING with 400s. Postpone with 40s → DROPPED, no obligation. | P4 |
| T10 | Floating count = 5, PARKED count = 2 → `SHRINK_OBLIGATION` and `DROP_OBLIGATION` on a PARKED item succeed. | P5 |
| T11 | Floating count = 5 → `PROMOTE_OBLIGATION` on a PARKED item returns `E_CAP_REACHED`. After dropping a FLOATING item, the same promote succeeds. | P6 |
| T12 | Kill process while ACTIVE at t=0; restart at t=+20min → block in PAUSED with `auto_paused = true`; restart at t=+10min → block in PENDING_REENTRY. | P7 |
| T13 | Same intent dispatched twice with the same `intent_id` within 60s → second returns `E_IDEMPOTENT_REPLAY`, state unchanged. | P8 |
| T14 | Block ACTIVE 20 min, no events (ping interval 3600), kill, restart 5s later → downtime ≤ 30s, block `PENDING_REENTRY`, elapsed within 30s of pre-crash. | v1.2 P1 |
| T15 | Idle 300 → `PENDING_REENTRY`; continue idle to 900 → `PAUSED` auto_paused; return at 1000 → prompt shows span, no claim; `CLAIM_IDLE` → `E_IDLE_NOT_CLAIMABLE`. | v1.2 P9 |
| T16 | Create block (PENDING), then `SLEEP` → block `DROPPED`, no obligation. | v1.2 P2 |
| T17 | Obligation `postpone_count = 3` → schedule → block `postpone_count = 3` → postpone → new obligation `postpone_count = 4`; source obligation `SUPERSEDED`; repetition affordance appears. | v1.2 P5 |
| T18 | `DEFER_TRIAGE` → `CREATE_BLOCK` allowed; open main window → triage reopens; second `DEFER_TRIAGE` → `E_TRIAGE_DEFERRED_LIMIT`. | v1.2 P6 |
| T19 | Triage with 3 FLOATING dropped and 2 PARKED kept → `Promote` action available; `PROMOTE_OBLIGATION` succeeds; `Keep` alone does not promote. | v1.2 P6 |
| T20 | `WAKE` with zero obligations → `triage_completed_at` set; `CREATE_BLOCK` succeeds immediately. | v1.2 P6 |
| T21 | `SET_QUIET_MODE {true}` suppresses pings; `QUIET_MODE_CHANGED` emitted. | v1.2 P7 |
| T22 | Block ACTIVE 2 min into 25-min interval; idle 6 min → `PENDING_REENTRY`; `CLAIM_IDLE` → next ping fires ~17 min after return (not 60s). `pending_idle_span_seconds` cleared on return. | v1.2.1 P1 |
| T23 | Block ACTIVE 2 min into 25-min interval; `PAUSE` for 30 min; `RESUME` → next ping fires ~23 min after resume (`remaining_ping_seconds` preserved), not 60s. `remaining_ping_seconds` cleared on resume. | v1.2.1 P1 |
| T24 | Block ACTIVE, `PAUSE` 30 min, `RESUME`, kill 3s later, restart → downtime ≈ 3s ≤ `idle_autopause` → `PENDING_REENTRY`, elapsed preserved. Does NOT auto-pause. | v1.2.1 P2 |
| T25 | Block `PENDING_REENTRY`, idle continues past autopause → `PAUSED` `auto_paused`; `remaining_ping_seconds` computed from retained `next_ping_at`; resume schedule uses it. | v1.2.1 P1 |
| T26 | `DEFER_TRIAGE` → `CREATE_BLOCK` succeeds; main window re-opens → `TRIAGE_REOPENED` → `CREATE_BLOCK` returns `E_TRIAGE_REQUIRED`; second `DEFER_TRIAGE` returns `E_TRIAGE_DEFERRED_LIMIT`. | v1.2.1 P3 |
| T27 | Block `PAUSED` (`auto_paused = true`), user returns and selects `KEEP_PAUSED` → `auto_paused = false`, `pending_idle_span_seconds = null`; subsequent `RESUME` works normally. | v1.2.1 P1, P3 |
| T28 | Block ACTIVE from t=0, idle at t=0..301s → `PENDING_REENTRY` rolls elapsed back to 0; `KEEP_PAUSED` → `elapsed_seconds` remains 0 (no phantom 301s). | v1.3 |
| T29 | Schedule FLOATING obligation → block `PENDING`, obligation `SCHEDULED_BLOCK`; `DROP` on `PENDING` (or `SLEEP`) → block `DROPPED`, source obligation reverts to `FLOATING` (or `PARKED` if at cap), `OBLIGATION_REVERTED` emitted. | v1.3 |
| T30 | OS suspend during `ACTIVE`, resume 20 min later → block routes through `PENDING_REENTRY` / `AUTO_PAUSED`, no immediate ping on lid-open. | v1.3 |
| T31 | `SNOOZE(60)` with `prewarn_seconds = 120` → pre-warning skipped (not fired late); ping fires at +60s. | v1.3 |
| T32 | Block ACTIVE 100s into 1500s interval, idle 1000s (or 600s) → `KEEP_PAUSED` → `remaining_ping_seconds = 1400` (frozen at `idle_since`); `RESUME` schedules ping at ~1400s. | v1.3 |
| T33 | `SET_QUIET_MODE {true}` with `ping_outstanding = true` → clears ping, emits `PING_RESPONDED` (`disposition = quiet_mode`), suppresses pre-warnings/pings; `SET_QUIET_MODE {false}` when `next_ping_at ≤ now` → re-anchors to `now + reentry_grace_seconds`. | v1.3 |
| T34 | `DEFER_TRIAGE` with main window unloaded → after `triage_defer_reminder_seconds`, `TRIAGE_REOPENED` updates badge only and re-closes gate without force-opening or focusing the main window. | v1.3 |
| T35 | Block crosses `planned_seconds` during pre-threshold idle (`OVERTIME_STARTED`), `IDLE_DETECTED` rolls `elapsed_seconds` back below `planned_seconds` (`overtime_started = false`), resumed work re-crosses `planned_seconds` → `OVERTIME_STARTED` emitted on the new upward crossing. | v1.3.1 |
| T36 | Block ACTIVE, user idle 200s (below threshold), OS suspend → rollback subtracts 200s; resume 100s later (`total = 300s ≤ idle_autopause`) → `CLAIM_IDLE` adds 300s with no double-count; resume 800s later (`total = 1000s > idle_autopause`) → transitions to `PAUSED` (`auto_paused = true`) **before** emitting `IDLE_RETURN_PROMPTED` (no claim offered). | v1.3.1 |
| T37 | Block ACTIVE, sub-threshold idle 100s → input returns (anchors cleared) → work 600s → OS suspend → elapsed unchanged (no stale rollback). | v1.4 |
| T38 | Block ACTIVE, idle 400s with +3600s forward wall-clock jump during idle → boottime monotonic `idle_span = 400s` (not 4000s); `CLAIM_IDLE` adds 400s. | v1.4 |
| T39 | `TRIAGE_DISPOSE` (`keep`) persists `triaged_day_id` and emits `TRIAGE_DISPOSED`; second `TRIAGE_DISPOSE` for same obligation returns `E_PRECONDITION_FAILED`; triage completes once all open obligations have `triaged_day_id == current_day.id`. | v1.4 |
| T40 | Second process launch while Engine is running fails fast via single-instance guard without opening a second SQLite writer. | v1.4 |
| T41 | Unanswered return prompt in `PENDING_REENTRY` with sustained user presence for `return_prompt_timeout_seconds` → auto-`CLAIM_IDLE` (if claimable) or auto-`KEEP_PAUSED`, logged `auto = true`; timer never freezes indefinitely. | v1.4.1 |
| T42 | Crash/quit-relaunch while user is actively typing (observed OS idle below debounce) → startup recovery immediately triggers return prompt instead of waiting for an idle→active edge. | v1.4.1 |
| T43 | Morning triage completes (`triage_completed_at` set) → start block → `POSTPONE` creates obligation → `CREATE_BLOCK` succeeds immediately (triage gate does not re-close). | v1.4.1 |
| T44 | Crash while `ACTIVE` with `downtime > idle_autopause` → restored `PAUSED` (`auto_paused = true`) has `next_ping_at = null` and `remaining_ping_seconds` preserved from `idle_since`; `RESUME` uses preserved remainder. | v1.4.1 |
| T45 | Block `ACTIVE` 10s after heartbeat → `POSTPONE` uses `elapsed_live` (not stale checkpoint), preserving exact remaining seconds. | v1.5 |
| T46 | Return prompt pending → user types 30s (`presence_accumulator = 30`), then re-idles → immediately auto-disposes (auto-`CLAIM_IDLE` crediting `span + 30`, starts fresh idle onset); does not credit absent time or stretch original `idle_since`. | v1.5 |
| T47 | Crash while `ACTIVE` with +3600s NTP wall-clock jump during 20s downtime (same `boot_id`, no reboot) → recovery matches `last_heartbeat_boot_id`, uses `last_heartbeat_boottime` (`downtime = 20s ≤ idle_autopause`), restores `next_ping_mono` from `next_ping_boottime` (ping deadline survives jump), and places block in `PENDING_REENTRY`. | v1.5.2 |
| T48 | Block `ACTIVE` 10 min with zero dispositions, kill, restart → periodic heartbeat persisted `elapsed_live` before re-anchoring; recovered `elapsed_seconds` is within one `heartbeat_interval_seconds` of 600s (not 0s). | v1.5.1 |
| T49 | Return prompt pending after 400s absence → user types 30s (`presence_accumulator = 30`), then OS suspends → auto-disposes first (credits `400 + 30`), then routes suspend cleanly as a new absence without losing the 30s of work. | v1.5.1 |
| T50 | Block `ACTIVE`, work 120s past at least one heartbeat, then idle to threshold (300s) → `IDLE_DETECTED` rolls back from `elapsed_live` (420 − 300 = 120) and rollback heartbeat stamp (case 3) preserves `elapsed_seconds = 120` (not 0 or 420). | v1.5.2 |
| T51 | Block `ACTIVE` 10s past last heartbeat → graceful `QUIT` (case 2 heartbeat) → restart → recovered `elapsed_seconds` equals exact pre-quit `elapsed_live` (0s lost). | v1.5.3 |
| T52 | Idle 800s → return (`pending_idle_span_seconds = 800` persisted) → type 150s → crash → restart → `pending_idle_span_seconds = 800` preserved, block stays `PENDING_REENTRY` and remains claimable (not falsely auto-paused at 950s). | v1.5.3 |
| T53 | Return prompt pending with overdue retained `next_ping_mono` → auto-`CLAIM_IDLE` fires on timeout/re-idle → next ping scheduled at `now + reentry_grace_seconds` (not immediate). | v1.5.4 |
| T54 | T52 mid-prompt crash → restart (`idle_since_mono` initialized) → user selects `KEEP_PAUSED` → `remaining_ping_seconds` preserved from `next_ping_mono − idle_since_mono` without error. | v1.5.4 |
| T55 | Return prompt pending → 2s input pause (`< idle_threshold`) does NOT auto-dispose (only pauses `presence_accumulator`); idle crossing `idle_threshold` triggers immediate auto-disposition. | v1.5.4 |
| T56 | Work 100s → idle → return (span 600) → type 30s → re-idle (`observed_idle ≥ idle_threshold`) → auto-`CLAIM_IDLE` credits 730s, back-dates fresh onset; next poll's rollback clamps to `mono_delta_uptime(heartbeat_uptime_mono)` (~0), preserving `elapsed_seconds = 730` (not 430). | v1.5.4 |

### 14.2 State × intent matrix and property tests

#### Exhaustive `BlockState × Intent` matrix

Every block-scoped intent MUST obey the following acceptance matrix (`OK` = accepted transition; error code = rejected without mutation):

| Intent | `NONE` | `PENDING` | `ACTIVE` (no ping) | `ACTIVE` (`ping_outstanding`) | `PAUSED` (`auto = false`) | `PAUSED` (`auto = true`) | `PENDING_REENTRY` |
|---|---|---|---|---|---|---|---|
| `CREATE_BLOCK` | `OK`* | `E_PRECONDITION_FAILED` | `E_PRECONDITION_FAILED` | `E_PRECONDITION_FAILED` | `E_PRECONDITION_FAILED` | `E_PRECONDITION_FAILED` | `E_PRECONDITION_FAILED` |
| `START_BLOCK` | `E_NOT_FOUND` | `OK`* | `E_INVALID_STATE` | `E_INVALID_STATE` | `E_INVALID_STATE` | `E_INVALID_STATE` | `E_INVALID_STATE` |
| `PAUSE` | `E_INVALID_STATE` | `E_INVALID_STATE` | `OK` | `OK` | `E_INVALID_STATE` | `E_INVALID_STATE` | `E_INVALID_STATE` |
| `RESUME` | `E_INVALID_STATE` | `E_INVALID_STATE` | `E_INVALID_STATE` | `E_INVALID_STATE` | `OK` | `OK` | `E_INVALID_STATE` |
| `CLAIM_IDLE` | `E_INVALID_STATE` | `E_INVALID_STATE` | `E_INVALID_STATE` | `E_INVALID_STATE` | `E_INVALID_STATE` | `E_IDLE_NOT_CLAIMABLE` | `OK`† |
| `KEEP_PAUSED` | `E_INVALID_STATE` | `E_INVALID_STATE` | `E_INVALID_STATE` | `E_INVALID_STATE` | `E_INVALID_STATE` | `OK` | `OK` |
| `COMPLETE` | `E_INVALID_STATE` | `E_INVALID_STATE` | `OK` | `OK` | `OK` | `OK` | `E_INVALID_STATE` |
| `DROP` | `E_INVALID_STATE` | `OK` | `OK` | `OK` | `OK` | `OK` | `E_INVALID_STATE` |
| `POSTPONE` | `E_INVALID_STATE` | `E_INVALID_STATE` | `OK` | `OK` | `OK` | `OK` | `OK` |
| `STILL_ON_IT` | `E_INVALID_STATE` | `E_INVALID_STATE` | `E_INVALID_STATE` | `OK` | `E_INVALID_STATE` | `E_INVALID_STATE` | `E_INVALID_STATE` |
| `SNOOZE` | `E_INVALID_STATE` | `E_INVALID_STATE` | `E_INVALID_STATE` | `OK` | `E_INVALID_STATE` | `E_INVALID_STATE` | `E_INVALID_STATE` |
| `SCHEDULE_OBLIGATION` | `OK`* | `E_PRECONDITION_FAILED` | `E_PRECONDITION_FAILED` | `E_PRECONDITION_FAILED` | `E_PRECONDITION_FAILED` | `E_PRECONDITION_FAILED` | `E_PRECONDITION_FAILED` |

*\*Subject to OPEN day and triage gate (`E_TRIAGE_REQUIRED` if gated). †`E_IDLE_NOT_CLAIMABLE` if `pending_idle_span_seconds > idle_autopause` or no return prompt pending. Non-block intents (`WAKE`, `SLEEP`, `SHRINK_OBLIGATION`, `DROP_OBLIGATION`, `PROMOTE_OBLIGATION`, `TRIAGE_DISPOSE`, `DEFER_TRIAGE`, `SET_QUIET_MODE`, `SET_RECURRING_CHECK`, `ACK_RECURRING_CHECK`, `SET_SETTING`, `SHOW_SURFACE`, `HIDE_SURFACE`, `QUIT`) are orthogonal to block state and governed by their §10.1 preconditions.*

#### Property-based invariant tests

Before v1 acceptance, the Engine test suite MUST verify every matrix cell above and run property-based tests over randomized event traces (including idle, OS suspend/resume, forward/backward wall-clock jumps, and crash/restart injection) asserting:
1. `elapsed_live` is non-decreasing except at live `IDLE_DETECTED` rollback corrections, and is always `≥ 0`.
2. **Time conservation (total disjoint partition):** within a boot session (re-anchored across simulated reboots), partition `mono_boottime_since_start` into four disjoint buckets determined by **disposition** (not raw state) — `claimed_active` (active work + claimed idle/suspend + credited post-return presence), `paused` (manual pause), `disclaimed_absence` (disclaimed idle, unclaimed suspend, auto-paused downtime), and `undecided_absence` (transient during a pending return prompt; MUST resolve to `claimed_active` or `disclaimed_absence` before leaving `PENDING_REENTRY`) — and assert:
   - In crash-free traces: `elapsed_live == claimed_active`.
   - After crash injection: `claimed_active − heartbeat_interval_seconds − crashed_undecided_presence ≤ elapsed_live ≤ claimed_active` (where `crashed_undecided_presence` is any in-memory `presence_accumulator` lost if a crash occurs mid-prompt before disposition).
   - Always: `elapsed_live ≤ mono_boottime_since_start`.
3. `remaining_seconds ≥ 0`; `FLOATING` count `≤ max_floating` at creation/promotion; lineage minutes conserved except by explicit `COMPLETE`, `SHRINK_OBLIGATION`, or `DROP` (`PENDING` revert conserves minutes).

---

## 15. Open items (pre-release verification)

- **O1:** Validate the committed **Option A** (`WebviewWindow`) focus and memory behavior on Windows: confirm `set_focusable(false)` + `WS_EX_NOACTIVATE` (and `WM_MOUSEACTIVATE` child-HWND handling if needed) satisfies T6 without stealing focus on click, confirm focus-hotkey toggle restores the previous foreground HWND (T7), confirm `msedgewebview2.exe` helpers terminate when all webviews unload (≤ 25 MB engine-only; ≤ 120 MB pill-visible), and confirm `QueryUnbiasedInterruptTime` vs. `QueryInterruptTime` across S3/Modern Standby plus `NtQuerySystemInformation(90)` (`BootIdentifier`).
- **O2:** OS idle and hotkey protocol parity on macOS and Linux — Windows uses `GetLastInputInfo`/`RegisterHotKey`; macOS uses `CGEventSourceSecondsSinceLastEventType`/Carbon (`Cmd+Shift+Alt`) plus `NSPanel` `.nonactivatingPanel` and `UNUserNotificationCenter` consent in onboarding; Linux v1 targets X11/XWayland (`XScreenSaver`/`XGrabKey`) with a documented Wayland degraded mode where `GlobalShortcuts` portal or `ext-idle-notify-v1` is absent.
- **O3:** Tray-icon state variants — finalize icon asset list (idle, active, ping outstanding, paused, triage reopened).
- **O4:** `reentry_grace_seconds` and `min_chunk` defaults to be confirmed against first dogfooding pass.
- **O5:** `heartbeat_interval_seconds` default tuning (15 vs 30) against crash-loss tolerance.

---

## 16. Change log

| Version | Change |
|---|---|
| v1.0 | Initial spec. |
| v1.1 | P1–P9 applied. Idle claim condition reachable and bound to recorded `idle_span`. `elapsed_seconds` may exceed `planned_seconds`; `OVERTIME_STARTED` event and non-alarm overtime display added. Check-in input model changed to click + chord; bare global key prohibited; O1 narrowed to implementation. Acceptance criteria corrected and regression tests T1–T13 added. PARKED reachable by shrink/drop/promote; no auto-promotion. Startup-after-crash uses `idle_autopause`. Intent envelope declares `intent_id`. `default_snooze_seconds` defined and bounded. |
| v1.2 | Heartbeat checkpoint; ping is orthogonal flag on ACTIVE; return-prompt intents (`CLAIM_IDLE`, `KEEP_PAUSED`) and `auto_paused` column; resume scheduling rule makes `reentry_grace_seconds` meaningful; obligation lineage (`postpone_count` copy, `SUPERSEDED`, §6.10); triage semantics rewritten (empty-set stamp, defer gate, `promote` action, re-open trigger); hotkey defaults changed to `Ctrl+Shift+Alt`; quiet mode and recurring check IPC added; `TRIAGE_DISPOSE` `seconds?`; `PENDING` block handled at `SLEEP`; autopause from `PENDING_REENTRY`; native pill/check-in surfaces pending spike; AC #8/#12 updated; AC #14/#15 and tests T14–T21 added. |
| v1.2.1 | Ping countdown semantics: `remaining_ping_seconds` stored on entry to PAUSED; `next_ping_at` retained on entry to PENDING_REENTRY; §4.3 resume rule uses the stored countdown or the retained wall-clock value, clamped to `reentry_grace_seconds`. Heartbeat stamped on every transition into ACTIVE. `pending_idle_span_seconds` cleared on RESUME and both KEEP_PAUSED branches. `TRIAGE_REOPENED` re-closes the triage gate. Tests T22–T27. |
| v1.3 | Pre-spike correctness freeze: rolled back pre-threshold idle elapsed on `IDLE_DETECTED` (fixes `CLAIM_IDLE` double-count and `KEEP_PAUSED` phantom time); allowed `DROP` on `PENDING` and reverted `SCHEDULED_BLOCK → FLOATING\|PARKED` on `PENDING` drop/`SLEEP`; routed OS suspend-resume through `PENDING_REENTRY`; added pre-warning-in-past skip rule and `SET_SETTING` cross-validation (with natural drain on `max_floating` lowering); froze `KEEP_PAUSED`/`AUTO_PAUSED` ping countdown at `idle_since`; specified quiet-mode enable/disable semantics; made engine-initiated `TRIAGE_REOPENED` badge-only (no forced window focus); added `Resume` to tray/pill, `hotkey_pill_toggle`, recurring-check behavior, `PING_RESPONDED` on ping-clearing intents, `OBLIGATION_SCHEDULED`/`OBLIGATION_REVERTED`/`SETTINGS_CHANGED` events, `PENDING_REENTRY` crash recovery, WAL `synchronous=FULL`, persisted `intent_dedup`, private working set memory metric, `egui`+AccessKit accessibility target, macOS `Cmd+Shift+Alt` defaults, Linux X11/Wayland degraded mode, and tests T28–T34. |
| v1.3.1 | Reconciled v1.3 second-order edges: explicit rollback on `ACTIVE \| OS suspend`; in-memory monotonic anchors for live elapsed/rollback deltas (§2.4, §5.1); reworded monotonicity invariant and `OVERTIME_STARTED` "once per upward crossing"; reconciled §9.5 triage modal with §6.8 active-block hold; aligned `PENDING_REENTRY` startup recovery with `ACTIVE` recovery (no stale prompt at startup); defined `PAUSED`/`PENDING_REENTRY` suspend rows and ordered autopause evaluation before return prompt on resume; specified resolved-default `CREATE_BLOCK` prewarn check, `recurring_check` ack-advancement/no-stacking, paused/reentry pill display, stale §13 wording, tests T35–T36, and §14.2 state × intent matrix + property tests. |
| v1.4 | Stack-verified pre-spike release: split uptime vs. boottime monotonic clocks (§2.4); mandated clearing `idle_since`/mono anchors on sub-threshold return while `ACTIVE` (§8.3); computed `idle_span` from boottime monotonic anchor (§4.2, §8.3); scoped rollback invariant to live transitions and set `idle_since`/mono anchors + clamped downtime on `ACTIVE` recovery (§3.2, §11); added `obligation.triaged_day_id` + `TRIAGE_DISPOSED` and rejected duplicate triage dispose (§3.3, §3.4, §6.8); mandated single-instance enforcement + lock guard (§2.1); specified `WS_EX_NOACTIVATE` temporary toggle for focus hotkey (§5.2), `tauri-plugin-notification >= 2.6` fallback (§9.3), `prewarn_emitted_for_ping_at` dedup (§3.2, §5.1), `QUIT` final heartbeat (§10.1, §11), null `remaining_ping_seconds` default on `RESUME` (§4.2), `recurring_check` enable/`WAKE` init (§3.6), monotonic `mono_boottime_since_start` in §14.2, updated O1/O5 for ADR-030, and added tests T37–T40. |
| v1.4.1 | Pre-spike freeze: added `return_prompt_timeout_seconds` auto-disposition on sustained presence and immediate presence check on startup recovery (ADR-031, §3.5, §4.2, §11); fixed triage gate precedence so mid-day `POSTPONE` never re-closes the gate (§6.8); fixed `ACTIVE → PAUSED` recovery to null `next_ping_at`, preserve `remaining_ping_seconds`, and initialize `idle_since_mono` (§11); fixed §14.2 conservation property to a disjoint partition (`claimed_active + paused + disclaimed_absence`) and corrected lineage exception list; mandated OS advisory lock (`LockFileEx`/`flock`, never deleted on exit) and user-initiated main-window surfacing on second launch (§2.1); restored previous foreground HWND after focus-hotkey dismissal (§5.2, T7); named `heartbeat_uptime_mono`, bounded `idle_threshold`/`idle_autopause`, clarified heartbeat `NORMAL` durability and best-effort `wal_checkpoint(TRUNCATE)`, softened QPC assertion to O1-measured, added macOS `NSPanel`/onboarding and Linux Option C path (O5), and added tests T41–T44. |
| v1.5 | Final freeze for spike & implementation: normatively defined `elapsed_live` (`elapsed_at_heartbeat + mono_delta_uptime`) for all live reads (§1, §3.2, §6.1); defined `presence_accumulator` predicate/reset/re-idle immediate auto-dispose and symmetric manual/auto crediting (§4.2); persisted `last_heartbeat_boottime` for monotonic crash recovery with reboot detection (§3.2, §11); switched Windows boottime API to `QueryInterruptTime` and removed stray `suspend_time` (§2.4, O1); filled the complete `BlockState × Intent` matrix and updated §14.2 with `undecided_absence` bucket, `elapsed_live`, and crash-injection tolerance; reconciled Linux WebKitGTK fallback exemption across §9.2/§12/O5; ordered advisory lock before SQLite open/migration (§2.1); unified `triaged_day_id` writer statements (§3.3, §6.2, §6.8); emitted `BLOCK_PAUSED(reason=auto_timeout)` on `auto_paused` timeout; marked `E_IDEMPOTENT_REPLAY` success-equivalent (§10.4); bounded `pill_opacity` and remaining settings (§3.5); added tests T45–T47. |
| v1.5.1 | Write-path & quantity reconciliation: replaced implied-boot-time reboot heuristic with OS `last_heartbeat_boot_id` UUID comparison so T47 is immune to NTP jumps (§3.2, §11); specified explicit 3-step periodic heartbeat write order (`elapsed_live` → persist → re-anchor `heartbeat_uptime_mono`) (§3.2); declared `presence_accumulator` as in-memory uptime-monotonic quantity and added §3.7 field/quantity lifecycle table; back-dated re-idle onset to `now − observed_idle`; auto-disposed pending return prompts before OS suspend (§4.2); mapped return prompt onto the §9.3 check-in surface with focus-hotkey & keyboard path; added `elapsed_live`/`remaining_seconds` to `STATE_SNAPSHOT`/`BLOCK_UPDATED` and 1Hz display cadence (§5.4, §10.3); switched `remaining_ping_seconds` to boottime mono deadline and re-anchored `next_ping_mono` on recovery; added reboot carve-out and disposition-based bucket note in §14.2; added UI drop-warning hint for `remaining < min_chunk` (§6.1) and tests T48–T49. |
| v1.5.2 | Final pre-spike polish: fixed rollback write path to subtract from `elapsed_live` and enumerated 3 explicit heartbeat stamp cases (entry, periodic, rollback/exit) so rollback stamps never re-derive pre-rollback elapsed (§3.2, §4.2, T50); persisted `idle_since_boottime` and `next_ping_boottime` for monotonic `PENDING_REENTRY` and ping-deadline recovery (§3.2, §3.7, §8.3, §11, T47); explicitly bounded `crashed_undecided_presence` in §14.2; added Windows `NtQuerySystemInformation(90)` `BootIdentifier` check to O1; updated stale AC #8, §13 wall-jump wording, §6.5/§10.1 shrink floor (`min(min_chunk, current)`), §5.4 monotonic surface interpolation, §9.2 `elapsed_live`, §9.3 return-prompt `Enter` key, and §3.7 completeness. |
| v1.5.3 | Self-audited final freeze: moved `QUIT` to heartbeat case 2 (0s loss on graceful exit, T51); added global atomic pairing invariants for the ping-deadline triple and idle-anchor quadruple plus terminal-state cleanup rule (§3.2, §4.2); preserved persisted `pending_idle_span_seconds` across mid-prompt crashes so claim eligibility isn't revoked (T52) and initialized `idle_since_mono` on `PAUSED(auto_paused)` startup recovery (§11); fixed last wall-clock checks in §4.3, §5.1, and §5.5 to use `next_ping_mono`; clarified idle-onset `NORMAL` durability, `TRIAGE_DISPOSE` default-shrink clamping vs. explicit-arg rejection, and §8.3 auto-claim wording. |
| v1.5.4 | Final handoff freeze: auto-`CLAIM_IDLE` explicitly runs full §4.3 ping-deadline rescheduling (T53); initialized `idle_since_mono` across all `PENDING_REENTRY` recovery branches (T54); named `idle_debounce_seconds = 5s` and defined pending-prompt re-idle as `observed_idle ≥ idle_threshold` (T55); clamped live rollback delta to `min(idle_delta, heartbeat_delta)` (T56); keyed pre-warning dedup by `prewarn_emitted_for_ping_boottime`; locked **Option A** (Tauri v2 `WebviewWindow` for all surfaces, re-baselined AC #12 to ≤ 120 MB pill-visible / ≤ 25 MB engine-only) and moved Options B & C to §17 as non-normative open alternatives. |

---

## 17. Open questions — deferred surface alternatives (non-normative)

v1 commits unconditionally to **Option A** (Tauri v2 `WebviewWindow` for all surfaces, with thin OS non-activating window-style hooks). The two native alternatives below are **not** in scope for v1 and are recorded only as revisit candidates if WebView2 focus-stealing or pill-visible memory proves unacceptable in production:

| Alternative | Architecture | Merits | Demerits |
|---|---|---|---|
| **Option B — `egui` + AccessKit on `tauri::Window`** | `egui` used as a library (`egui` + `egui_glow` + AccessKit) inside a raw `tauri::Window` (`unstable` feature) on Tauri's main loop for pill & check-in; main window stays WebView2. | Single cross-platform Rust UI for overlays; keeps total memory ≤ 50 MB when main window is closed; AccessKit exposes UIA/NSAccessibility/AT-SPI; avoids WebView2 child-HWND focus quirks. | Depends on Tauri v2's `unstable` multi-webview/raw-window API; requires hand-wiring an OpenGL/glow context, custom repaint scheduling, and AccessKit HWND adapter onto TAO's event loop; splits frontend stack between HTML/CSS (main/triage) and Rust `egui` (pill/check-in). |
| **Option C — Per-OS native overlay windows** | Plain Win32 HWND controls on Windows (`WS_EX_NOACTIVATE` + `WM_MOUSEACTIVATE → MA_NOACTIVATE`), `NSPanel` + `.nonactivatingPanel` on macOS, WebKitGTK fallback on Linux; main window stays WebView2. | Zero WebView2 focus-steal risk; ~5–15 MB total RAM all day (crushes ≤ 50 MB budget); native UIA/NSAccessibility for free with zero extra GUI crates; no `unstable` Tauri APIs. | Hard-codes overlay UIs per OS (three separate native UI implementations/maintenance paths for a solo developer); inconsistent styling between native OS widgets and the WebView2 main window. |

---

*Rationale, research mapping, alternatives considered, and rejected designs are deferred to the companion decisions document (`TK-DECISIONS-001`).*
