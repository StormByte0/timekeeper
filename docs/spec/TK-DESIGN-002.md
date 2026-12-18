# Feature & UX Expansion Specification — *Timekeeper* v2

**Doc ID:** TK-DESIGN-002
**Status:** Frozen v2.0 (Handoff-Ready — Addendum to `TK-DESIGN-001` v1.5.4)
**Audience:** implementer
**Normative language:** MUST / MUST NOT / SHOULD / MAY follow RFC 2119.
**Compatibility rule:** All v1 invariants in `TK-DESIGN-001` v1.5.4 (rolling day, sole-writer engine, `elapsed_live`, atomic pairing, crash recovery, no shame, no silent auto-starting of blocks, and all 82 v1 engine tests) MUST remain intact unless explicitly extended below.

---

## 0. Motivation & Scope

First-pass usage of v1 surfaced three concrete gaps that make the app feel bare-bones in daily use:

1. **No recurring schedule / routines:** Users cannot define weekday commitments (e.g. `09:00–17:00` work, `08:00–16:00` school, Wednesday `18:00–19:00` music class, weekend activities) or interval-repeatable tasks (`every N days`, e.g. laundry every 4 days).
2. **No untimed tasks or multi-alert nudges:** Every block currently requires `planned_seconds ≥ 60`, and `recurring_check` is capped at a single instance with a 15-minute floor. Users need both open-ended focus blocks (no planned duration, just periodic check-ins) and multiple lightweight periodic alerts ("check your phone", "drink water", "stretch") that run independently of the focus block slot.
3. **Slot-occupied friction & sparse UI inputs:** Trying to add a new task while a block is active/paused hits an `E_PRECONDITION_FAILED` error ("a block already occupies this slot") instead of letting the user queue it or switch cleanly. Input controls also lack quick presets, direct queue capture, and one-click start.

**In scope (v2):**
- **§0.5:** **Composable Behavior Traits + Starter Presets** — instead of hardcoding a fixed list of 4 task types, every item is defined by orthogonal behavior traits (slot mode, time tracking, recurrence & clock/wake/sleep anchor, `Done` behavior, unfinished/debt behavior, optional checklist), with `Task`, `Routine`, `Alert`, and `Leisure` provided as one-click UI presets plus full customizability.
- **§1:** Recurring routines anchored either to **wall clock (`CLOCK`)** (e.g. `09:00–17:00` work, Wed `18:00` music class) OR to the **biological rolling day (`AFTER_WAKE` / `WIND_DOWN`)** (e.g. `30m after wake: meds`, `14h after wake: wind-down`), plus `EVERY_N_DAYS` repeatable tables.
- **§2:** Untimed (open-ended) focus blocks (`planned_seconds = null`), **zero-debt activities** (e.g. leisure/gaming), and multi-instance background periodic alerts ("Nudges") where `Done` re-arms the interval rather than closing permanently.
- **§3:** Optional multi-step checklists on any item — supporting both persistent recurring items (e.g. phone, laptop, wallet, keys) and one-off "next occurrence" items added after creation (e.g. "bring document tomorrow").
- **§4:** Anytime queue capture (`CREATE_OBLIGATION`), one-click Start / Switch flows, and preset + customizable UI input controls.
- **§5:** Forward-only SQLite Schema v2 migration, IPC additions, and v2 acceptance criteria.

**Still out of scope (v2):** External calendar sync (Google/Outlook), cloud accounts, streaks/gamification, silent auto-starting of blocks without user intent (P7 remains in force).

---

## 0.5 Composable Behavior Model (Traits, Not Rigid Types)

v1 modeled every activity as a single debt-bearing `block`. Hardcoding only 3 or 4 fixed types is also too brittle — real routines and habits span hybrids (e.g. a weekend leisure routine, a 30-minutes-after-wake meds alert with a checklist, or an untimed daily habit with no debt).

Instead, v2 models item behavior from **five orthogonal traits**, and surfaces common shapes (`Task`, `Routine`, `Alert`, `Leisure`) as **one-click starter presets** whose traits can be freely mixed and edited:

| Trait | Values | Meaning |
|---|---|---|
| **`slot_mode`** | `FOCUS_SLOT` \| `BACKGROUND` | `FOCUS_SLOT` occupies the active focus slot & pill; `BACKGROUND` runs concurrently alongside anything (never occupies the slot). |
| **`duration_mode`** | `TIMED` \| `OPEN_ENDED` \| `INSTANT` | `TIMED` counts up against `planned_seconds`; `OPEN_ENDED` counts up for time awareness with no target/overtime; `INSTANT` has no elapsed timer (cue/check-off only). |
| **`schedule_mode` + `anchor_basis`** | `ONE_OFF` \| `WEEKLY` \| `EVERY_N_DAYS` \| `INTERVAL` × `UNANCHORED` \| `CLOCK` \| `AFTER_WAKE` \| `WIND_DOWN` | Supports both **wall-clock** schedules (`09:00–17:00`) and **biological wake/sleep** schedules (`+30m after WAKE`, `wind-down before SLEEP`), plus `every N days` and within-day repeating intervals. |
| **`on_done`** | `CLOSE` \| `REARM` | `CLOSE` marks this occurrence completed; `REARM` acknowledges and immediately schedules the next occurrence after `interval_seconds` (never closes permanently). |
| **`on_unfinished`** | `QUEUE_DEBT` \| `SKIP_CLEAN` | `QUEUE_DEBT` moves remaining time to `FLOATING` debt queue & daily triage; `SKIP_CLEAN` ends/skips with zero debt and never enters triage. |

**Starter Presets (UI shortcuts over the traits above — not a closed enum):**

| Preset | `slot_mode` | `duration_mode` | `schedule_mode` | `on_done` | `on_unfinished` |
|---|---|---|---|---|---|
| **Task / Obligation** | `FOCUS_SLOT` | `TIMED` (or `OPEN_ENDED`) | `ONE_OFF` | `CLOSE` | `QUEUE_DEBT` |
| **Routine** | `FOCUS_SLOT` | `TIMED` / `OPEN_ENDED` / `INSTANT` | `WEEKLY` or `EVERY_N_DAYS` (`CLOCK`, `AFTER_WAKE`, or `WIND_DOWN`) | `CLOSE` | `SKIP_CLEAN` (or `QUEUE_DEBT`) |
| **Periodic Alert / Nudge** | `BACKGROUND` | `INSTANT` | `INTERVAL` | `REARM` | `SKIP_CLEAN` |
| **Leisure / Open Activity** | `FOCUS_SLOT` | `OPEN_ENDED` | `ONE_OFF` (or `WEEKLY`) | `CLOSE` | `SKIP_CLEAN` |

Any item — regardless of preset or custom trait mix — MAY also carry an optional checklist (§3).

---

## 1. Recurring Daily & Repeatable Obligations (Routines)

### 1.1 Concepts
A **Routine Template** (`routine_template`) is a reusable definition that generates a ready-to-run **Routine Instance** (`routine_instance`) for a Day when its recurrence rule matches. Two recurrence kinds and four timing anchors MUST be supported:

**Recurrence kinds:**
1. **`WEEKLY`** — recurs on a user-selected subset of weekdays (`Mon`..`Sun` bitmask), e.g. Mon–Fri work/school, Wed music class, Sat–Sun weekend activities.
2. **`EVERY_N_DAYS`** — recurs on a repeatable table with a configurable gap of `interval_days` (`1..365`, e.g. every 3 days, every 7 days), anchored to either `FIXED_CADENCE` or `FROM_COMPLETION` (default for chores).

**Timing anchor basis (`anchor_basis` — supports both clock-based and biological wake/sleep-based routines, preserving P2):**
1. **`CLOCK`** — anchored to local wall time (`start_time_local` / optional `end_time_local`, e.g. `09:00–17:00` Work, `18:00–19:00` Music class).
2. **`AFTER_WAKE`** — anchored to an offset from the rolling Day's `WAKE` (`day.started_at + wake_offset_seconds`, e.g. `+30m after wake: Meds & breakfast`, `+2h after wake: Study`), working identically whether the user wakes at 7:00 AM or 2:00 PM.
3. **`WIND_DOWN`** — anchored to the end-of-day wind-down phase (either `day.started_at + wake_offset_seconds`, e.g. `+14h after wake`, or surfaced when the user triggers a `Wind down` cue before `SLEEP`, e.g. *"Pack bag for tomorrow, check evening checklist, take night meds"*).
4. **`UNANCHORED`** — anytime during the open Day (no specific time window).

### 1.2 Data model (Schema v2)

**`routine_template`**

| Field | Type | Notes |
|---|---|---|
| `id` | uuid | PK |
| `title` | text | 1–120 chars |
| `kind` | enum | `WEEKLY`, `EVERY_N_DAYS` |
| `days_mask` | int | nullable; 7-bit mask (`Mon=1 .. Sun=64`), required when `kind = WEEKLY` |
| `interval_days` | int | nullable; `1..365`, required when `kind = EVERY_N_DAYS` |
| `cadence_mode` | enum | `FIXED_CADENCE`, `FROM_COMPLETION` (default `FROM_COMPLETION` for `EVERY_N_DAYS`) |
| `next_due_date` | text | nullable `YYYY-MM-DD` (local date); required for `EVERY_N_DAYS` |
| `anchor_basis` | enum | `UNANCHORED`, `CLOCK`, `AFTER_WAKE`, `WIND_DOWN` (default `UNANCHORED`) |
| `start_time_local` | text | nullable `HH:MM` (24h local time; used when `anchor_basis = CLOCK`) |
| `end_time_local` | text | nullable `HH:MM` (when `anchor_basis = CLOCK`; if both start & end set, default `planned_seconds` derives from span, supporting cross-midnight) |
| `wake_offset_seconds` | int | nullable; `≥ 0`, offset from `day.started_at` when `anchor_basis ∈ {AFTER_WAKE, WIND_DOWN}` |
| `duration_mode` | enum | `TIMED`, `OPEN_ENDED`, `INSTANT` (default `TIMED` if `planned_seconds` set, else `OPEN_ENDED`) |
| `planned_seconds` | int | nullable; `null` for `OPEN_ENDED`/`INSTANT`, else `≥ 60` |
| `ping_interval_seconds` | int | nullable; inherits `settings.default_ping_interval` if null |
| `prewarn_seconds` | int | nullable; inherits `settings.default_prewarn` if null |
| `window_remind_minutes` | int | nullable; `0..120`, default `10` when `anchor_basis ≠ UNANCHORED` |
| `on_unfinished` | enum | `SKIP_CLEAN`, `QUEUE_DEBT` (default `SKIP_CLEAN` — replaces boolean `carry_over_if_missed`) |
| `preset_tag` | text | nullable UI tag (e.g. `"routine"`, `"leisure"`, `"custom"`) |
| `enabled` | boolean | default `true` |
| `created_at` | timestamp | ISO-8601 UTC |

**Validation rules (`CREATE_ROUTINE` / `UPDATE_ROUTINE`):**
- `kind = WEEKLY`: `days_mask` MUST be in `1..=127` (`interval_days` ignored/null).
- `kind = EVERY_N_DAYS`: `interval_days` MUST be in `1..=365`; `next_due_date` defaults to `local_today` if omitted on create.
- `anchor_basis = CLOCK`: `start_time_local` (`HH:MM`, `00:00`–`23:59`) MUST be provided; if `end_time_local` is also provided and `duration_mode = TIMED` with `planned_seconds` omitted, `planned_seconds` derives from the span (supporting cross-midnight).
- `anchor_basis = AFTER_WAKE`: `wake_offset_seconds` MUST be `≥ 0`.
- `anchor_basis = WIND_DOWN`: `wake_offset_seconds` MAY be `null` (surfaced in Today's wind-down section) or `≥ 0` (offset from `day.started_at`).
- `duration_mode = TIMED`: resolved `planned_seconds` MUST be `≥ 60`; `duration_mode ∈ {OPEN_ENDED, INSTANT}`: `planned_seconds` MUST be `null`.
- Resolved `prewarn_seconds < ping_interval_seconds` when `duration_mode ≠ INSTANT` (same rule as v1 §3.2).

**`routine_instance`** (materialized per open Day)

| Field | Type | Notes |
|---|---|---|
| `id` | uuid | PK |
| `template_id` | uuid | FK → `routine_template` |
| `day_id` | uuid | FK → `day` |
| `title` | text | copied from template |
| `anchor_basis` | enum | copied from template (`UNANCHORED`, `CLOCK`, `AFTER_WAKE`, `WIND_DOWN`) |
| `target_start_at` | timestamp | nullable UTC; resolved at `WAKE` from `start_time_local` (for `CLOCK`) or `day.started_at + wake_offset_seconds` (for `AFTER_WAKE`/`WIND_DOWN`) |
| `start_time_local` | text | nullable `HH:MM` (display label for `CLOCK`) |
| `end_time_local` | text | nullable `HH:MM` |
| `duration_mode` | enum | `TIMED`, `OPEN_ENDED`, `INSTANT` |
| `planned_seconds` | int | nullable |
| `on_unfinished` | enum | `SKIP_CLEAN`, `QUEUE_DEBT` |
| `preset_tag` | text | nullable; copied from template |
| `state` | enum | `UPCOMING`, `STARTED`, `COMPLETED`, `SKIPPED` |
| `block_id` | uuid | nullable FK → `block` |
| `window_notified_at` | timestamp | nullable; deduplicates approaching-window notice |

### 1.3 Behavior & invariants
- **Materialization on `WAKE`:** When `WAKE` opens a Day, the Engine evaluates local date/weekday at `started_at` and creates one `routine_instance` (`UPCOMING`) for every enabled `WEEKLY` template matching today's weekday and every enabled `EVERY_N_DAYS` template with `next_due_date ≤ local_today`. Creating or enabling a template mid-day that matches today MAY immediately materialize an instance for the current Day.
- **No silent auto-start (P7 preserved):** Routines MUST NEVER auto-start a focus block or preempt an active block. The user explicitly clicks `Start` (or `Switch to this`) on a routine instance, which creates and starts a `block` linked via `routine_instance.block_id`.
- **Separate from the `FLOATING` debt cap:** Routine instances live in Today's **Schedule / Routines** section and MUST NOT count against `max_floating` (default 5), so a full school/work day never crowds out postponed tasks.
- **Approaching-window cue:** If an `UPCOMING` instance has `target_start_at` (resolved from `CLOCK`, `AFTER_WAKE`, or `WIND_DOWN`) and `window_remind_minutes > 0`, the Engine emits a passive, non-focus-stealing `ROUTINE_WINDOW_APPROACHING` notice once when `now` enters `[target_start_at − window_remind_minutes, target_start_at]` (suppressed in `quiet_mode`).
- **Day end (`SLEEP`) & shame-free skip:** Unstarted `UPCOMING` instances at `SLEEP` transition to `SKIPPED` silently (no failure styling, no confirmation). If `on_unfinished = QUEUE_DEBT`, they convert into a `FLOATING`/`PARKED` obligation instead. `INSTANT` routines (e.g. a checklist-only `"30m after wake: Meds & keys"`) are completed directly via `COMPLETE_ROUTINE` without occupying the focus slot (`START_ROUTINE` on an `INSTANT` routine MUST be rejected with `E_PRECONDITION_FAILED`).
- **Linked block resolution:** When a `block` started from a `routine_instance` reaches a terminal state:
  - `COMPLETED` → `routine_instance.state = COMPLETED` (and advances `next_due_date` if `EVERY_N_DAYS` + `FROM_COMPLETION`).
  - `DROPPED` from `ACTIVE`/`PAUSED`/`PENDING_REENTRY` → `routine_instance.state = SKIPPED`.
  - `DROPPED` from `PENDING` (revert per v1 §6.10) → `routine_instance.state` reverts to `UPCOMING` and `block_id = null`.
  - `POSTPONED` → `routine_instance.state` remains `STARTED` (any debt is tracked by the resulting obligation if `on_unfinished = QUEUE_DEBT`).
- **`EVERY_N_DAYS` advancement:**
  - `FIXED_CADENCE`: `next_due_date` advances by `interval_days` on materialization (or past `local_today` if multiple intervals elapsed while the app was closed — never generates duplicate backlog instances).
  - `FROM_COMPLETION`: `next_due_date` advances to `local_today + interval_days` when the linked block reaches `COMPLETED` (or `routine_instance` is marked `COMPLETED`).

---

## 2. Untimed Tasks & Multi-Instance Periodic Alerts ("Nudges")

### 2.1 Open-ended / untimed blocks (`planned_seconds = null`)
Users MUST be able to create and start a focus block **without** entering planned minutes:

- **Schema delta:** `block.planned_seconds` becomes **nullable** (`NULL` or `≥ 30`; `CREATE_BLOCK` validates `≥ 60` when non-null). `obligation.remaining_seconds` also becomes **nullable** (`NULL` = untimed task in queue, else `> 0`).
- **Timer & ping behavior:**
  - `elapsed_live` counts up normally at 1 Hz.
  - `remaining_seconds` is `null` (UI hides remaining/overtime text and shows only count-up elapsed + next check-in countdown).
  - `OVERTIME_STARTED` MUST NOT fire when `planned_seconds` is `null`.
  - Periodic check-in pings (`ping_interval_seconds`, default 1500s) and pre-warnings run identically to timed blocks.
- **Postponing an untimed block:**
  - `POSTPONE` on an untimed block transitions the block to `POSTPONED` and creates a `FLOATING` (or `PARKED`) obligation with `remaining_seconds = null` (does not drop via `min_chunk`).
  - `SHRINK_OBLIGATION` on an untimed obligation is rejected with `E_PRECONDITION_FAILED` (or allows assigning a target duration if desired — in v2, assigning a duration is done via `UPDATE_OBLIGATION`).

- **Short timed block vs. longer ping interval (`ping_interval_seconds > planned_seconds`):**
  - If a user creates a timed block whose `ping_interval_seconds` exceeds `planned_seconds` (e.g. a 1-minute task with a 5-minute check-in), the UI SHOULD surface a subtle non-blocking hint offering **Make this a Periodic Alert** (§2.2) or **Untimed mode** so repeating 1-minute habits do not get forced into overtime/overflow blocks.

### 2.2 Multi-instance Periodic Alerts ("Nudges")
Replace v1's single-instance `recurring_check` cap (§3.6 / ADR-017) with **unlimited lightweight periodic alerts** (`periodic_alert` table, migrating any existing `recurring_check` row into it):

| Field | Type | Notes |
|---|---|---|
| `id` | uuid | PK |
| `label` | text | 1–80 chars (e.g. `"Check your phone"`, `"Drink water"`, `"Stretch / posture"`) |
| `interval_seconds` | int | `60–86400` (1 min – 24 h; lowers v1's 15-min floor so short nudges work) |
| `active_start_local` | text | nullable `HH:MM` (optional active window, e.g. `08:00–22:00`) |
| `active_end_local` | text | nullable `HH:MM` |
| `next_due_at` | timestamp | nullable UTC |
| `pending_since` | timestamp | nullable UTC; non-null while an alert notice is currently awaiting `ACK_ALERT` / `SNOOZE_ALERT` |
| `enabled` | boolean | default `true` |
| `last_ack_at` | timestamp | nullable UTC |

**Behavior:**
- **`Done` re-arms; never closes permanently:** Clicking `Done` (`ACK_ALERT`) on a periodic alert MUST clear `pending_since = null`, set `last_ack_at = now`, and schedule `next_due_at = now + interval_seconds`. Clicking `Snooze` (`SNOOZE_ALERT`) clears `pending_since = null` and sets `next_due_at = now + seconds`. Unlike a one-off focus block where `Done` (`COMPLETE`) closes the task forever, a periodic alert continues recurring until explicitly disabled (`enabled = false`) or deleted (`DELETE_ALERT`).
- **Creation & enable anchoring:** On `CREATE_ALERT` (or `UPDATE_ALERT` transitioning `enabled: false → true`), if a Day is `OPEN`, set `next_due_at = now + interval_seconds` and `pending_since = null`; if `CLOSED`, set `next_due_at = null` (anchored on next `WAKE`).
- **Completely independent of the focus block slot:** Periodic alerts fire whether a block is `ACTIVE`, `PAUSED`, or no block is running (as long as a Day is `OPEN` and `quiet_mode = false`, and current local time is within `active_start_local..active_end_local` if both are set; when `active_start_local > active_end_local`, the window wraps across midnight).
- **Non-interrupting & non-stacking:** When `now ≥ next_due_at` and `pending_since IS NULL` (and `ping_outstanding = false`), the Engine sets `pending_since = now` and emits `ALERT_DUE`. Renders as a calm, non-focus-stealing notice (on the pill / Today banner / transient toast) with `Done` (`ACK_ALERT`) and `Snooze` (`SNOOZE_ALERT`, default `300s`). Never collides with an outstanding block ping (`ping_outstanding = true` holds `ALERT_DUE` until the ping clears). Missed intervals never stack because `pending_since IS NOT NULL` suppresses re-emission until acknowledged or snoozed.
- **Day lifecycle:** On `WAKE`, enabled alerts clear `pending_since = null` and re-anchor `next_due_at = now + interval_seconds` (overnight time never triggers a flood of stale alerts). On `SLEEP`, clear `pending_since = null`.

### 2.3 Zero-Debt / Open Activities (`block.on_unfinished = SKIP_CLEAN`, e.g. Leisure)
Non-obligation activities (gaming, reading, watching shows, hobbies, unwinding) need **time-blindness awareness without obligation debt**:

- **Schema delta:** Add `block.on_unfinished` (`QUEUE_DEBT` | `SKIP_CLEAN`, default `QUEUE_DEBT`) and `block.preset_tag` (optional UI tag, e.g. `"task"`, `"routine"`, `"leisure"`, `"custom"`).
- **Time tracking & pings:**
  - Counts up `elapsed_live` on the always-on-top pill so the user can feel time passing without a cliff.
  - `planned_seconds` is optional (acts as a soft awareness budget only — crossing it emits a calm visual cue on the pill, never debt).
  - Periodic check-in pings (`ping_interval_seconds`, default configurable or 1800s/30m) act as gentle **"time check — still on it / want to wrap up?"** cues so hyperfocus doesn't silently swallow hours.
- **Zero-debt exit:**
  - When `block.on_unfinished = SKIP_CLEAN`, `POSTPONE`, `DROP`, `COMPLETE`, `SLEEP`, or `SWITCH_TO_*` MUST NEVER create a `FLOATING` or `PARKED` obligation and MUST NEVER enter daily triage.
  - `IDLE_DETECTED` / `PENDING_REENTRY` still applies honestly so leaving an activity paused on screen doesn't inflate logged time.

---

## 3. Optional Multi-Step Checklists (Recurring & One-Off Items)

### 3.1 Motivation
Multi-step tasks and routines often have concrete sub-items that are easy to forget in the moment (e.g., a daily `Work` routine having a persistent checklist of `Phone`, `Laptop`, `Wallet`, `Keys`). Users also need to **attach new checklist items after creation** — including adding a **one-off item** in the evening (e.g., `"Bring signed document"`) to tomorrow's `Work` routine so it automatically appears on the next occurrence and clears itself afterward.

### 3.2 Data model (`checklist_item`, Schema v2)

| Field | Type | Notes |
|---|---|---|
| `id` | uuid | PK |
| `parent_kind` | enum | `ROUTINE_TEMPLATE`, `ROUTINE_INSTANCE`, `BLOCK`, `OBLIGATION` |
| `parent_id` | uuid | ID of the owning entity |
| `label` | text | 1–120 chars |
| `scope` | enum | `RECURRING`, `ONE_OFF` (meaningful on `ROUTINE_TEMPLATE`; defaults to `ONE_OFF` on blocks/obligations/instances) |
| `checked` | boolean | default `false` (always `false` on `ROUTINE_TEMPLATE`) |
| `sort_order` | int | `≥ 0` |
| `created_at` | timestamp | ISO-8601 UTC |

### 3.3 Behavior & invariants
- **Always optional & editable post-creation:** Any non-terminal `block` (`PENDING`/`ACTIVE`/`PAUSED`/`PENDING_REENTRY`), `FLOATING`/`PARKED` `obligation`, `UPCOMING`/`STARTED` `routine_instance`, or `routine_template` MAY have 0..N checklist items added, toggled (`TOGGLE_CHECKLIST_ITEM` rejected on `ROUTINE_TEMPLATE` and terminal blocks), or deleted at any time after creation. Deleting a `routine_template` or `obligation` MUST cascade-delete its `checklist_item` rows.
- **Materialization from `ROUTINE_TEMPLATE` → `ROUTINE_INSTANCE`:**
  - Every `RECURRING` item on the template is copied (with `checked = false`) onto the newly materialized `routine_instance`.
  - Every `ONE_OFF` item queued on the template (e.g., `"Bring document"` added the evening before) is **moved** onto the newly materialized `routine_instance` (removed from the template once materialized) so it appears on that next occurrence only and does not repeat on future days.
- **Lineage preservation across block/obligation transitions:**
  - Starting a `routine_instance` copies its checklist items (preserving `checked` state) onto the created `block`.
  - `POSTPONE` copies the block's checklist items (preserving `checked` state) onto the resulting `obligation`; `SCHEDULE_OBLIGATION` / `SWITCH_TO_OBLIGATION` copies them back onto the new `block`.
  - Reverting a `PENDING` block (§6.10) preserves the source obligation's checklist untouched.
- **Non-blocking & shame-free (P6):** Completing a block or routine with unchecked items MUST ALWAYS be allowed with no blocking confirmation or warning styling. Checklists are memory aids, not completion gates.
- **UI:**
  - Active block card, queued obligation cards, and Today's routine cards show a collapsible inline checklist (showing progress like `2/4`) with an inline `+ Add item` input.
  - On the `Routines` tab (and via a quick `"Add item for next time"` action on any routine), users can add either a **Every time (`RECURRING`)** item or a **Next time only (`ONE_OFF`)** item.

---

## 4. Queue Capture & UI Ergonomics (Eliminating the Slot-Occupied Wall)

### 4.1 Anytime queue capture (`CREATE_OBLIGATION`) & Switch flow
Users MUST NEVER hit a dead-end error dialog when adding a new task while a block is already in the slot:

- **New intent `CREATE_OBLIGATION`:**
  - Payload: `{title, planned_seconds?, preset_tag?}` (`planned_seconds = null` creates an untimed obligation).
  - Preconditions: `OPEN` day (no active-block restriction; allowed even before triage completes so thoughts can always be captured).
  - Behavior: Creates a `FLOATING` obligation (or `PARKED` if floating count `≥ max_floating`) with `postpone_count = 0`. If `day.triage_completed_at` is already set, stamps `triaged_day_id = current_day.id` so it never re-closes the triage gate. Emits `OBLIGATION_CREATED`.
- **One-click Start (`CREATE_AND_START_BLOCK`):**
  - Payload: `{title, planned_seconds?, on_unfinished?, preset_tag?, ping_interval_seconds?, prewarn_seconds?}`.
  - Preconditions: `OPEN` day, triage gate satisfied, **no block currently occupying the slot**.
  - Behavior: Atomically creates and starts the block in one transaction (eliminating the two-step `Create` → `Start` click when the slot is free).
- **One-click Switch (`SWITCH_TO_BLOCK`, `SWITCH_TO_OBLIGATION`, `START_ROUTINE { switch_if_occupied: true }`):**
  - When a block already occupies the slot (`ACTIVE`, `PAUSED`, `PENDING`, `PENDING_REENTRY`), the user MAY choose **"Switch to this now"**, which atomically:
    1. Resolves the current block cleanly (`PENDING` → `DROP`/revert per v1 §6.10; `ACTIVE`/`PAUSED`/`PENDING_REENTRY` → `POSTPONE`, disclaiming any undecided `PENDING_REENTRY` absence per v1 §4.2, and queueing its remainder only if `on_unfinished = QUEUE_DEBT`), and
    2. Creates and starts the new block (or schedules & starts the chosen obligation/routine).
- **Quick-extend (`EXTEND_BLOCK`):**
  - Payload: `{block_id, delta_seconds}` (`delta_seconds` in `60..14400`, e.g. `+600` for `+10m`).
  - Preconditions: block is non-terminal and timed (`planned_seconds IS NOT NULL`).
  - Behavior: Adds `delta_seconds` to `planned_seconds`; if `elapsed_live < new_planned`, resets `overtime_started = false`; emits `BLOCK_UPDATED`.

### 4.2 UI upgrades (`main.html`, `pill.html`, `checkin.html`)

1. **Preset + customizable "Add" bar on `Today` (never shows a slot-occupied error):**
   - Always visible and always enabled while a Day is `OPEN` (even mid-block).
   - **Starter preset chips + expandable `Customize behavior` drawer:** `[Task]` `[Leisure]` `[Routine]` `[Alert]` pre-fill the §0.5 traits, and an optional **Customize** toggle lets the user freely mix any trait (`Clock` vs. `After wake` vs. `Wind-down` anchor, `Timed` vs. `Open-ended` vs. `Instant`, `Keep debt if unfinished` vs. `No debt`, `Close` vs. `Re-arm on Done`).
   - **When slot is empty:** Primary button = **Start now** (`CREATE_AND_START_BLOCK`); secondary button = **Add to queue** (`CREATE_OBLIGATION`).
   - **When a block occupies the slot:** For `FOCUS_SLOT` tasks, primary button automatically switches to **Add to queue** (`CREATE_OBLIGATION`) and secondary button = **Switch now** (resolves current block per its `on_unfinished` trait and starts this one). For `BACKGROUND` alerts, primary button = **Save alert** (starts immediately without touching the focus slot). No slot-occupied error dialog ever appears.
   - **Quick duration chips:** `[No limit]` `[10m]` `[15m]` `[25m]` `[45m]` `[60m]` + custom minutes field.
   - **Quick check-in cadence chips:** `[10m]` `[15m]` `[25m]` `[45m]` + custom minutes field.
   - **Optional global quick-capture hotkey** (`Ctrl+Shift+Alt+N` / `Cmd+Shift+Alt+N`, configurable): opens main window focused directly on the "Add a task" title input.
2. **New `Routines` tab (4th tab in `main.html`: `Today` | `Routines` | `Alerts` | `History` | `Settings`):**
   - **Weekly schedule view:** Mon–Sun chips/columns showing weekday routines with optional `HH:MM–HH:MM` windows (e.g., `Mon–Fri 09:00–17:00 Work`, `Wed 18:00–19:00 Music class`).
   - **Repeatable table (`Every N days`):** Clean list showing label, `Every N days`, cadence mode (`from completion` / `fixed`), next due date, enable switch, edit/delete.
   - **Quick Routine form:** Title, Weekly weekday toggles OR Every-N-days input, optional Start–End time pickers (auto-calculating duration) OR duration chips/untimed, ping interval override, carry-over toggle.
3. **New `Alerts` tab (replaces the single buried recurring-check box in Settings):**
   - Add/edit/toggle/delete multiple periodic alerts ("Drink water every 45m", "Check phone every 20m", "Posture check every 30m").
   - Quick presets + custom minutes + optional active-hours window (`Start–End`).
   - Active pending alert notices appear calmly on `Today` and as a subtle secondary line/chip on the pill with one-click `Done` / `Snooze`.
4. **`Today` view improvements:**
   - **Today's Schedule (Routines)** card above/beside the Queue: shows today's `UPCOMING` routines in chronological order (windowed first, then unwindowed) with `Start` (or `Switch now` if a block is active) and `Skip` (no confirmation).
   - **Queue (`FLOATING`)** cards: show `Start` (or `Switch now` when a block is active), `Shrink` (for timed items), `Edit` (title/minutes), and `Drop` (no confirmation).
   - **Active block card:** supports untimed display cleanly (count-up elapsed, no fake `00:00 remaining`), inline `Pause`/`Resume`, `Postpone`, `Done`, `Drop`, and `+10m` quick-extend for timed blocks.

---

## 5. Schema v2 Migration, IPC Contract & Acceptance Criteria

### 5.1 Forward-only SQLite Schema v2
- Bump `SCHEMA_VERSION` from `1` to `2` (forward-only migration in `store.rs`):
  - Recreate/alter `block` so `planned_seconds` is nullable (`CHECK (planned_seconds IS NULL OR planned_seconds >= 30)`) and add `on_unfinished TEXT NOT NULL DEFAULT 'QUEUE_DEBT' CHECK (on_unfinished IN ('QUEUE_DEBT','SKIP_CLEAN'))` and `preset_tag TEXT`.
  - Recreate/alter `obligation` so `remaining_seconds` is nullable (`CHECK (remaining_seconds IS NULL OR remaining_seconds > 0)`).
  - Create tables `routine_template`, `routine_instance`, `periodic_alert`, and `checklist_item`.
  - Migrate any existing row from `recurring_check` into `periodic_alert` (keeping `recurring_check` read-compatible or retired cleanly).

### 5.2 New IPC Intents & Events

**New Intents (§10.1 extension):**

| Intent | Payload | Preconditions |
|---|---|---|
| `CREATE_OBLIGATION` | `{title, planned_seconds?, preset_tag?}` | OPEN day (slot may be occupied) |
| `UPDATE_OBLIGATION` | `{obligation_id, title?, remaining_seconds?}` | obligation FLOATING or PARKED (`remaining_seconds` null or `≥ 60`) |
| `CREATE_AND_START_BLOCK` | `{title, planned_seconds?, on_unfinished?, preset_tag?, ping_interval_seconds?, prewarn_seconds?}` | OPEN day, slot empty, triage gate satisfied (`on_unfinished` ∈ `QUEUE_DEBT\|SKIP_CLEAN`, default `QUEUE_DEBT`) |
| `SWITCH_TO_BLOCK` | `{title, planned_seconds?, on_unfinished?, preset_tag?, ping_interval_seconds?, prewarn_seconds?}` | OPEN day, slot occupied, triage gate satisfied |
| `SWITCH_TO_OBLIGATION` | `{obligation_id}` | OPEN day, obligation FLOATING/PARKED, triage gate satisfied |
| `EXTEND_BLOCK` | `{block_id, delta_seconds}` | block non-terminal, `planned_seconds IS NOT NULL`, `delta_seconds` in `60..14400` |
| `CREATE_ROUTINE` | `{title, kind, anchor_basis?, days_mask?, interval_days?, cadence_mode?, next_due_date?, start_time_local?, end_time_local?, wake_offset_seconds?, duration_mode?, planned_seconds?, ping_interval_seconds?, prewarn_seconds?, window_remind_minutes?, on_unfinished?, preset_tag?}` | valid recurrence, anchor, and duration fields (§1.2) |
| `UPDATE_ROUTINE` | `{template_id, ...}` | template exists; valid updated fields |
| `DELETE_ROUTINE` | `{template_id}` | template exists; cascade-deletes template checklist items |
| `START_ROUTINE` | `{instance_id, switch_if_occupied?}` | OPEN day, instance UPCOMING, `duration_mode ≠ INSTANT`, triage gate satisfied |
| `COMPLETE_ROUTINE` | `{instance_id}` | OPEN day, instance UPCOMING, `duration_mode = INSTANT` |
| `SKIP_ROUTINE` | `{instance_id}` | instance UPCOMING |
| `CREATE_ALERT` | `{label, interval_seconds, active_start_local?, active_end_local?}` | `interval_seconds` in `60..86400` |
| `UPDATE_ALERT` | `{alert_id, label?, interval_seconds?, enabled?, active_start_local?, active_end_local?}` | alert exists |
| `DELETE_ALERT` | `{alert_id}` | alert exists |
| `ACK_ALERT` | `{alert_id}` | alert enabled; clears `pending_since`, re-arms `next_due_at = now + interval_seconds` |
| `SNOOZE_ALERT` | `{alert_id, seconds?}` | alert enabled; clears `pending_since`, `seconds` default `300`, range `60..3600` |
| `ADD_CHECKLIST_ITEM` | `{parent_kind, parent_id, label, scope?}` | parent exists & non-terminal (`scope` defaults `ONE_OFF`; `RECURRING` valid only on `ROUTINE_TEMPLATE`) |
| `TOGGLE_CHECKLIST_ITEM` | `{item_id, checked}` | item exists, parent is not `ROUTINE_TEMPLATE` or terminal block |
| `DELETE_CHECKLIST_ITEM` | `{item_id}` | item exists |

**New Events (§3.4 / §10.2 extension):**
`ROUTINE_CREATED`, `ROUTINE_UPDATED`, `ROUTINE_DELETED`, `ROUTINE_MATERIALIZED`, `ROUTINE_WINDOW_APPROACHING`, `ROUTINE_COMPLETED`, `ROUTINE_SKIPPED`, `ALERT_CREATED`, `ALERT_UPDATED`, `ALERT_DELETED`, `ALERT_DUE`, `ALERT_ACKED`, `ALERT_SNOOZED`, `CHECKLIST_ITEM_ADDED`, `CHECKLIST_ITEM_TOGGLED`, `CHECKLIST_ITEM_DELETED`.

**Snapshot extension (§10.3):**
`Snapshot` MUST additionally include:
- `routines_today`: ordered list of `routine_instance` views for the open Day (each embedding its `checklist` items).
- `routine_templates`: list of all `routine_template` views (each embedding its `RECURRING` and queued `ONE_OFF` `checklist` items).
- `alerts`: list of all `periodic_alert` views (including `pending_since` so Today and the pill can render active notices with `Done`/`Snooze`).
- `checklist`: embedded on `active_block` and each item in `obligations`.

### 5.3 v2 Acceptance Criteria
1. All 82 v1 engine tests continue to pass without modification to v1 invariants.
2. Both `CLOCK`-anchored routines (`Mon–Fri 09:00–17:00 Work`, `Wed 18:00–19:00 Music class`) and rolling-day routines (`AFTER_WAKE + 15m Morning meds`, `WIND_DOWN`) materialize at `WAKE`, do not consume `max_floating` slots, never auto-start, emit a single passive approaching-window notice, and resolve according to `on_unfinished` (`SKIP_CLEAN` or `QUEUE_DEBT`) at `SLEEP` if unstarted.
3. An `EVERY_N_DAYS` routine (`interval_days = 4`, `FROM_COMPLETION`) materializes when `next_due_date ≤ local_today` and advances `next_due_date` to `completion_date + 4 days` on completion without creating duplicate backlog rows if the app was closed for 10 days.
4. An untimed block (`planned_seconds = null`) counts up at 1 Hz, emits periodic check-in pings, never emits `OVERTIME_STARTED`, and postpones into an untimed `FLOATING` obligation.
5. Multiple `periodic_alert` instances (e.g. `"Drink water"` every 45m + `"Check phone"` every 20m) fire independently of block state, wait while `ping_outstanding = true`, never stack missed notices, and clicking `Done` (`ACK_ALERT`) re-arms `next_due_at = now + interval_seconds` instead of permanently closing the alert.
6. Adding a `RECURRING` checklist (`Phone`, `Laptop`, `Wallet`, `Keys`) and a post-creation `ONE_OFF` item (`"Bring signed document"`) to a `Work` routine template copies all `RECURRING` items and moves the `ONE_OFF` item onto the next materialized day's `Work` instance (and removes the `ONE_OFF` item from subsequent days); checklist items can be added/toggled on active blocks and travel across `POSTPONE` → `SCHEDULE_OBLIGATION` lineage without blocking completion.
7. Adding a new task while a block is `ACTIVE` succeeds via `CREATE_OBLIGATION` (Add to queue) or `SWITCH_TO_BLOCK` (postpone current + start new) — the user never sees a dead-end "a block already occupies this slot" error.
8. `Today`, `Routines`, and `Alerts` tabs provide starter presets (`Task`, `Routine`, `Alert`, `Leisure`) with expandable trait controls (`Target` vs `Open`, `Queue if unfinished` vs `Drop cleanly`, `Clock time` vs `After wake` / `Before sleep` / `Anytime`), quick duration/cadence chips, weekday toggles, repeatable `Every N days` table, inline checklists (with "Every time" vs. "Next time only" add), and one-click `Start now` / `Add to queue` / `Switch now` controls.
9. Any block configured with `on_unfinished = SKIP_CLEAN` (including the `Leisure` starter preset) counts up on the pill with gentle time-check pings, and stopping, postponing, switching, or ending the day (`SLEEP`) NEVER creates a `FLOATING` or `PARKED` obligation and NEVER enters triage.

### 5.4 Required v2 Engine Tests (T57–T70)

| ID | Test | Covers |
|---|---|---|
| T57 | Schema v1 → v2 migration preserves existing `day`, `block`, `obligation`, `event`, `settings` rows and migrates any `recurring_check` row into `periodic_alert`. | §5.1 |
| T58 | `WEEKLY` `CLOCK` routine (`Mon–Fri 09:00–17:00`) materializes on matching weekday at `WAKE`, emits `ROUTINE_WINDOW_APPROACHING` once in window, does not consume `max_floating`, skips cleanly at `SLEEP` when `SKIP_CLEAN`, or queues debt when `QUEUE_DEBT`. | §1.3 |
| T59 | `AFTER_WAKE` (`+900s`) and `WIND_DOWN` routines resolve `target_start_at` from `day.started_at`, regardless of wall clock hour. | §1.1, §1.3 |
| T60 | `EVERY_N_DAYS` (`FROM_COMPLETION` & `FIXED_CADENCE`) materializes when `next_due_date ≤ local_today` without duplicate backlog rows after 10 offline days; `FROM_COMPLETION` advances on block/routine completion. | §1.3 |
| T61 | `INSTANT` routine completes via `COMPLETE_ROUTINE` without occupying focus slot; `START_ROUTINE` on `INSTANT` returns `E_PRECONDITION_FAILED`. | §1.3, §5.2 |
| T62 | Untimed block (`planned_seconds = null`) accrues `elapsed_live`, emits pings, never emits `OVERTIME_STARTED`, and `POSTPONE` creates untimed `FLOATING` obligation (`remaining_seconds = null`). | §2.1 |
| T63 | `SKIP_CLEAN` block (`Leisure` preset) never creates an obligation on `POSTPONE`, `DROP`, `SLEEP`, or `SWITCH_TO_*`, and never enters triage. | §2.3 |
| T64 | Multiple `periodic_alert` rows fire independently, respect `active_start_local..active_end_local` (including cross-midnight), hold during `ping_outstanding = true`, never stack while `pending_since IS NOT NULL`, and `ACK_ALERT` re-arms `next_due_at = now + interval_seconds`. | §2.2 |
| T65 | `WAKE` clears `pending_since` and re-anchors enabled alerts so overnight time never triggers a flood of alerts. | §2.2 |
| T66 | `ROUTINE_TEMPLATE` with `RECURRING` items (`Phone`, `Keys`) + queued `ONE_OFF` item (`Bring document`): first `WAKE` copies `RECURRING` and moves `ONE_OFF` to instance; second `WAKE` has only `RECURRING`. | §3.3 |
| T67 | Checklist items copy from `routine_instance` → `block` → `POSTPONE` → `obligation` → `SCHEDULE_OBLIGATION` → `block` preserving `checked` state; `COMPLETE` succeeds with unchecked items. | §3.3 |
| T68 | `CREATE_OBLIGATION` succeeds while a block is `ACTIVE` (no slot-occupied error), respects `max_floating` spillover to `PARKED`, and stamps `triaged_day_id` if triage is already complete. | §4.1 |
| T69 | `SWITCH_TO_BLOCK`, `SWITCH_TO_OBLIGATION`, and `START_ROUTINE { switch_if_occupied: true }` atomically resolve `ACTIVE`/`PAUSED`/`PENDING`/`PENDING_REENTRY` current block and start the target (preserving §14.2 conservation). | §4.1 |
| T70 | `EXTEND_BLOCK` increases `planned_seconds`, resets `overtime_started` if `elapsed_live < new_planned`, and rejects untimed or terminal blocks. | §4.1, §5.2 |
