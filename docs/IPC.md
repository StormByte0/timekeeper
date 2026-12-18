# IPC contract (§10)

The transport-agnostic contract between the engine and any surface (shell
webviews, CLI, future clients). The Tauri shell and the CLI both speak
exactly this.

## Intents (Surface → Engine)

Envelope — every intent, no exceptions:

```json
{
  "intent_id": "c0ffee00-…uuid…",
  "name": "CREATE_BLOCK",
  "payload": { "title": "Deep work", "planned_seconds": 1500 },
  "ts": "optional-client-note"
}
```

* `intent_id` is client-generated (uuid) and deduplicated for ≥ 60 s
  (persisted across crashes, §11). A duplicate returns
  `E_IDEMPOTENT_REPLAY`, which is **success-equivalent** — never show it as
  an error.
* Payloads are JSON-serializable and versioned by name (§2.3).
* The engine is the sole writer (ADR-004): there is no other mutation API.

| Intent | Payload | Precondition notes (§10.1) |
|---|---|---|
| `WAKE` | `{}` | no OPEN day |
| `SLEEP` | `{}` | OPEN day; resolves any block per §7.1, then resolves routine instances (v2 §1.3) and clears alert notices (§2.2) |
| `CREATE_BLOCK` | `{title, planned_seconds?, ping_interval_seconds?, prewarn_seconds?, on_unfinished?, preset_tag?}` | open day, empty slot, triage gate satisfied; `planned_seconds` null = untimed (v2 §2.1) or ≥ 60; resolved prewarn < resolved interval |
| `START_BLOCK` | `{block_id}` | block PENDING; triage gate |
| `PAUSE` / `RESUME` | `{}` | ACTIVE / PAUSED |
| `CLAIM_IDLE` | `{}` | PENDING_REENTRY with a recorded span ≤ idle_autopause |
| `KEEP_PAUSED` | `{}` | PENDING_REENTRY or PAUSED(auto) |
| `COMPLETE` | `{}` | ACTIVE or PAUSED |
| `DROP` | `{}` | PENDING, ACTIVE or PAUSED — never a confirmation (ADR-010) |
| `POSTPONE` | `{}` | ACTIVE, PAUSED or PENDING_REENTRY; below min_chunk ⇒ drop (§6.1); untimed queues untimed debt (v2 §2.1); `SKIP_CLEAN` postpones with zero debt (v2 §2.3) |
| `STILL_ON_IT` | `{}` | ACTIVE with outstanding ping |
| `SNOOZE` | `{seconds: 60–1800}` | ACTIVE with outstanding ping |
| `SCHEDULE_OBLIGATION` | `{obligation_id}` | obligation FLOATING/PARKED, empty slot, triage gate; checklist travels onto the block (v2 §3.3) |
| `SHRINK_OBLIGATION` | `{obligation_id, seconds}` | clamped to `[min(min_chunk, current), current]` (§6.5); untimed ⇒ `E_PRECONDITION_FAILED` (v2 §2.1) |
| `DROP_OBLIGATION` | `{obligation_id}` | FLOATING or PARKED; cascade-deletes its checklist |
| `PROMOTE_OBLIGATION` | `{obligation_id}` | PARKED and floating count < max_floating |
| `TRIAGE_DISPOSE` | `{obligation_id, action: keep\|shrink\|drop\|promote, seconds?}` | triage open; not already dispositioned this day; explicit out-of-range seconds rejected (§10.1); shrink rejected on untimed items |
| `DEFER_TRIAGE` | `{}` | triage open; once per day |
| `SET_QUIET_MODE` | `{enabled: bool}` | §5.5 semantics; `true → false` re-anchors enabled alerts (v2 R5) |
| `SET_SETTING` | `{key, value}` | §3.5 ranges + cross-validation (now incl. `hotkey_quick_capture`) |
| `SHOW_SURFACE` / `HIDE_SURFACE` | `{surface: main\|pill\|checkin}` | engine acks; visibility is shell-side (DEVIATIONS #16) |
| `QUIT` | `{}` | stamps the case-2 heartbeat if ACTIVE (§11) |

### Deprecated v1 intents (R1 — kept for backward compatibility)

| Intent | Payload | Notes |
|---|---|---|
| `SET_RECURRING_CHECK` | `{enabled, label?, interval_seconds?}` | **Deprecated.** Operates on the migrated v1 row (id in `meta.legacy_alert_id`); interval bounds stay 900–43200; logs `SETTINGS_CHANGED` exactly as v1. New surfaces MUST use `CREATE_ALERT`/`UPDATE_ALERT`. |
| `ACK_RECURRING_CHECK` | `{}` | **Deprecated.** Re-arms the legacy row; logs `RECURRING_CHECK_ACKED` (the v2 `ACK_ALERT` on the same row logs `ALERT_ACKED`). |

### v2 intents (TK-DESIGN-002 §5.2)

| Intent | Payload | Precondition notes |
|---|---|---|
| `CREATE_OBLIGATION` | `{title, planned_seconds?, preset_tag?}` | OPEN day; **no slot/triage restriction** (§4.1 anytime capture); `planned_seconds` null = untimed; FLOATING under `max_floating` else PARKED; stamps `triaged_day_id` when triage already completed |
| `UPDATE_OBLIGATION` | `{obligation_id, title?, remaining_seconds?}` | FLOATING/PARKED; `remaining_seconds` absent = unchanged, **null = make untimed**, value = new target (≥ 60) — both directions allowed (R9 n9) |
| `CREATE_AND_START_BLOCK` | `{title, planned_seconds?, on_unfinished?, preset_tag?, ping_interval_seconds?, prewarn_seconds?}` | OPEN day, **empty slot**, triage gate; one transaction |
| `SWITCH_TO_BLOCK` | `{…same as CREATE_AND_START_BLOCK…}` | OPEN day, **occupied slot**, triage gate; resolves current per §4.1 (debt only when `QUEUE_DEBT`) then starts the new block atomically |
| `SWITCH_TO_OBLIGATION` | `{obligation_id}` | OPEN day, FLOATING/PARKED, triage gate; resolves current (if any) then schedules + starts |
| `EXTEND_BLOCK` | `{block_id, delta_seconds: 60–14400}` | non-terminal, timed; resets `overtime_started` when elapsed < new plan; emits `BLOCK_UPDATED` |
| `CREATE_ROUTINE` | `{title, kind, days_mask?, interval_days?, cadence_mode?, next_due_date?, anchor_basis?, start_time_local?, end_time_local?, wake_offset_seconds?, duration_mode?, planned_seconds?, ping_interval_seconds?, prewarn_seconds?, window_remind_minutes?, on_unfinished?, preset_tag?, enabled?}` | §1.2 validation; CLOCK span derives `planned_seconds`; mid-day creation matching today materializes immediately (§1.3 MAY) |
| `UPDATE_ROUTINE` | `{template_id, …same optional fields…}` | absent = unchanged, JSON null = clear; re-validated as a whole; `disabled → enabled` matching today materializes |
| `DELETE_ROUTINE` | `{template_id}` | cascade-deletes UPCOMING instances on open days; resolved instances retained with `template_id = NULL` (R3) |
| `START_ROUTINE` | `{instance_id, switch_if_occupied?}` | instance UPCOMING, `duration_mode ≠ INSTANT`, triage gate; occupied slot requires `switch_if_occupied: true`; copies the instance checklist onto the block (§3.3) |
| `COMPLETE_ROUTINE` | `{instance_id}` | instance UPCOMING and `duration_mode = INSTANT`; advances `FROM_COMPLETION` cadence |
| `SKIP_ROUTINE` | `{instance_id}` | instance UPCOMING; no confirmation; `QUEUE_DEBT` instances convert into an obligation; explicit skip advances `FROM_COMPLETION` cadence (R4) |
| `CREATE_ALERT` | `{label, interval_seconds: 60–86400, active_start_local?, active_end_local?}` | `next_due = now + interval` on an OPEN day else null (anchored on WAKE) |
| `UPDATE_ALERT` | `{alert_id, label?, interval_seconds?, enabled?, active_start_local?, active_end_local?}` | enabling (`false → true`) anchors; disabling clears a pending notice (R9 n5) |
| `DELETE_ALERT` | `{alert_id}` | permanent |
| `ACK_ALERT` | `{alert_id}` | alert enabled; clears `pending_since`, re-arms `next_due = now + interval` — never closes (§2.2) |
| `SNOOZE_ALERT` | `{alert_id, seconds?: 60–3600 (default 300)}` | clears `pending_since`, delays the next due |
| `ADD_CHECKLIST_ITEM` | `{parent_kind, parent_id, label, scope?}` | parent exists & non-terminal; `scope` defaults `ONE_OFF`; `RECURRING` valid **only** on `ROUTINE_TEMPLATE` |
| `TOGGLE_CHECKLIST_ITEM` | `{item_id, checked}` | rejected on templates and terminal/resolved parents |
| `DELETE_CHECKLIST_ITEM` | `{item_id}` | any item |

**Trait validity matrix (R8).** The §0.5 traits are enforced structurally at
the intent level: `CREATE_ALERT` is the *only* producer of
`BACKGROUND + INTERVAL + REARM` items; every block/routine/obligation path
produces `FOCUS_SLOT + CLOSE` items. `on_done = REARM` outside
`periodic_alert` is unreachable (`E_INVALID_PAYLOAD` on any attempt to
smuggle it into block-creating payloads). `FOCUS_SLOT × INTERVAL` has no
intent and cannot be constructed. The Customize drawer mirrors this: the
`REARM` option is disabled unless `BACKGROUND + INTERVAL` is selected.

**Errors** (§10.4 + documented extensions):

```json
{ "code": "E_TRIAGE_REQUIRED", "message": "…", "success_equivalent": false }
```

`E_INVALID_STATE`, `E_PRECONDITION_FAILED`, `E_NOT_FOUND`,
`E_TRIAGE_REQUIRED`, `E_TRIAGE_DEFERRED_LIMIT`, `E_CAP_REACHED`,
`E_IDLE_NOT_CLAIMABLE`, `E_INVALID_SETTING`, `E_HOTKEY_CONFLICT`,
`E_IDEMPOTENT_REPLAY` — plus engine extensions `E_INVALID_PAYLOAD`,
`E_STORAGE` (DEVIATIONS #5).

## Events (Engine → Surface)

Transport-specific:

* **Shell**: Tauri `app.emit("tk://event", { name, ts, payload })` to all
  windows; plus 1 Hz `"tk://block_updated"` with the `BlockView` while a
  block is ACTIVE (§5.4 cadence — surfaces interpolate locally).
* **CLI**: one JSON line per event, `{"event": name, "ts", "payload"}`.

Event names (§10.2): `STATE_SNAPSHOT`, `BLOCK_UPDATED`, `OVERTIME_STARTED`,
`PING_EMITTED`, `PING_REEMITTED`, `PING_RESPONDED`, `PREWARN_EMITTED`,
`IDLE_DETECTED`, `IDLE_RETURN_PROMPTED`, `RETURN_PROMPT_REQUIRED`,
`SYSTEM_SUSPENDED`, `SYSTEM_RESUMED`, `TRIAGE_REQUIRED`, `TRIAGE_DISPOSED`,
`TRIAGE_DEFERRED`, `TRIAGE_REOPENED`, `OBLIGATION_UPDATED`,
`OBLIGATION_SCHEDULED`, `OBLIGATION_REVERTED`, `OBLIGATION_PROMOTED`,
`OBLIGATION_SUPERSEDED`, `DAY_UPDATED`, `QUIET_MODE_CHANGED`,
`SETTINGS_CHANGED`, `RECURRING_CHECK_DUE`, `ERROR`.

v2 events (TK-DESIGN-002 §5.2): `BLOCK_UPDATED` (also a log row via
`EXTEND_BLOCK`), `ROUTINE_CREATED`, `ROUTINE_UPDATED`, `ROUTINE_DELETED`,
`ROUTINE_MATERIALIZED`, `ROUTINE_WINDOW_APPROACHING`, `ROUTINE_COMPLETED`,
`ROUTINE_SKIPPED`, `ALERT_CREATED`, `ALERT_UPDATED`, `ALERT_DELETED`,
`ALERT_DUE`, `ALERT_ACKED`, `ALERT_SNOOZED`, `CHECKLIST_ITEM_ADDED`,
`CHECKLIST_ITEM_TOGGLED`, `CHECKLIST_ITEM_DELETED`.

Surface-only names (never persisted to the event log): `STATE_SNAPSHOT`,
`RETURN_PROMPT_REQUIRED`, `TRIAGE_REQUIRED`, `ERROR`. `BLOCK_UPDATED` is
dual: the 1 Hz per-second `BlockView` pushes are surface-only (§5.4), while
the `EXTEND_BLOCK`-issued `BLOCK_UPDATED` **is** an append-only log row
(v2 §4.1). Everything else is also an append-only log row (§3.4).

Key payloads:

* `PING_EMITTED`: `{title, elapsed_live, remaining_seconds, overtime}` (`remaining_seconds` null for untimed)
* `RETURN_PROMPT_REQUIRED`: `{span_seconds, claimable, offer_claim, offer_postpone}`
* `IDLE_RETURN_PROMPTED`: `{span_seconds, claimable, state}`
* `RETURN_PROMPT_ANSWERED`: `{action: claim_idle|keep_paused, auto, idle_span_seconds?, presence_seconds?}`
* `PING_RESPONDED`: `{disposition: still_on_it|snooze|pause|postpone|complete|drop|idle|suspend|quiet_mode|auto_snooze, auto}`
* `IDLE_DETECTED`: `{reason: idle_threshold|os_suspend|recovery, span_seconds?, downtime_seconds?}`
* `AUTO_PAUSED`: `{remaining_ping_seconds, reason?}`
* `OVERTIME_STARTED`: `{elapsed_live, planned_seconds}` (untimed blocks never emit it — v2 §2.1)
* `TRIAGE_REOPENED`: `{trigger: timer|main_window_open|startup_recovery}`
* `ROUTINE_MATERIALIZED`: `{template_id, title, target_start_at, next_due_date}`
* `ROUTINE_WINDOW_APPROACHING`: `{title, target_start_at, remind_minutes}` — once per instance, passive, suppressed in quiet mode
* `ALERT_DUE`: `{label}` — fires at most once per alert until ACK/SNOOZE; held while a block ping is outstanding; `active_start_local > active_end_local` wraps across midnight
* `BLOCK_POSTPONED`: `reason` is `sleep` | `sleep_skip_clean` | `skip_clean` | `switch` (v2 debt split visible via `debt: bool`)
* `BLOCK_DROPPED`: `reason` is `sleep_pending` | `sleep_below_min_chunk` | `below_min_chunk` | `switch_reverted_pending` | `switch_below_min_chunk`

## Snapshot (§10.3)

`get_snapshot` (shell) / `{"cmd":"snapshot"}` (CLI) returns the full state
with computed values and an interpolation anchor:

```json
{
  "as_of_ts": "…", "boottime_mono": 123456,
  "day": null | { "id", "started_at", "status", "day_elapsed_seconds",
                  "triage_required", "triage_deferred", "triage_completed_at" },
  "block": null | { "id", "title", "state", "planned_seconds", "elapsed_live",
                    "remaining_seconds", "on_unfinished", "preset_tag", "checklist",
                    "source_obligation_id", "ping_interval_seconds", "prewarn_seconds",
                    "next_ping_in_seconds", "ping_outstanding", "overtime_started",
                    "auto_paused", "pending_idle_span_seconds", "can_claim_idle",
                    "return_prompt_pending", "idle_onset_active" },
  "floating": [ { "id", "title", "remaining_seconds", "remaining_minutes",
                  "preset_tag", "checklist", "postpone_count", "state", "repetition_flag" } ],
  "parked": [ …same… ],
  "quiet_mode": false,
  "recurring_check": null | { "label", "interval_seconds", "enabled",
                             "next_due_at", "notice_pending" },
  "routines_today": [ { "id", "template_id", "title", "anchor_basis",
                       "target_start_at", "start_time_local", "end_time_local",
                       "duration_mode", "planned_seconds", "on_unfinished",
                       "preset_tag", "state", "block_id", "checklist",
                       "window_remind_minutes" } ],
  "routine_templates": [ { "id", "title", "kind", "days_mask", "interval_days",
                           "cadence_mode", "next_due_date", "anchor_basis",
                           "start_time_local", "end_time_local", "wake_offset_seconds",
                           "duration_mode", "planned_seconds", "ping_interval_seconds",
                           "prewarn_seconds", "window_remind_minutes", "on_unfinished",
                           "preset_tag", "enabled", "checklist" } ],
  "alerts": [ { "id", "label", "interval_seconds", "active_start_local",
                "active_end_local", "next_due_at", "pending_since", "enabled",
                "last_ack_at", "legacy" } ],
  "stats": { "blocks_completed", "blocks_postponed", "obligations_floating",
            "total_obligation_minutes" },
  "settings": { "…all §3.5 keys + hotkey_quick_capture…" }
}
```

v2 rendering rules:

* `planned_seconds` / `remaining_seconds` are **null for untimed items** —
  hide remaining/overtime text and show a count-up chip instead (v2 §2.1).
  Untimed obligations contribute 0 to `total_obligation_minutes`.
* `routines_today` is ordered: windowed (chronological) first, then
  unwindowed; WIND_DOWN instances with a null offset have
  `target_start_at: null` and render in the Today "Wind Down" section (R6).
* `alerts` is ordered: pending first (badge them), then enabled, then id.
  `pending_since` non-null = an active notice awaiting Done/Snooze.
  `legacy: true` marks the migrated v1 row (style it, keep it editable via
  `UPDATE_ALERT`).
* `checklist` items: `{id, label, checked, scope, sort_order}` — progress
  rendering like `2/4`; never a completion gate (P6).

Rendering rules: while `state === "ACTIVE"`, interpolate
`elapsed_live += (now − as_of_ts receipt)` using a **monotonic** anchor
(`performance.now()` in webviews, never wall `Date`); when not ACTIVE,
display the frozen value. Never render a stale checkpoint (§10.3).

## History (§9.4)

`get_history({event_type: string|null, limit, offset})` →
`{ rows: [{id, ts, type, entity_id, payload}], total }`, newest first,
append-only (no update/delete paths exist in the engine).
