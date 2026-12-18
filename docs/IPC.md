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
| `SLEEP` | `{}` | OPEN day; resolves any block per §7.1 |
| `CREATE_BLOCK` | `{title, planned_seconds, ping_interval_seconds?, prewarn_seconds?}` | open day, empty slot, triage gate satisfied; resolved prewarn < resolved interval |
| `START_BLOCK` | `{block_id}` | block PENDING; triage gate |
| `PAUSE` / `RESUME` | `{}` | ACTIVE / PAUSED |
| `CLAIM_IDLE` | `{}` | PENDING_REENTRY with a recorded span ≤ idle_autopause |
| `KEEP_PAUSED` | `{}` | PENDING_REENTRY or PAUSED(auto) |
| `COMPLETE` | `{}` | ACTIVE or PAUSED |
| `DROP` | `{}` | PENDING, ACTIVE or PAUSED — never a confirmation (ADR-010) |
| `POSTPONE` | `{}` | ACTIVE, PAUSED or PENDING_REENTRY; below min_chunk ⇒ drop (§6.1) |
| `STILL_ON_IT` | `{}` | ACTIVE with outstanding ping |
| `SNOOZE` | `{seconds: 60–1800}` | ACTIVE with outstanding ping |
| `SCHEDULE_OBLIGATION` | `{obligation_id}` | obligation FLOATING/PARKED, empty slot, triage gate |
| `SHRINK_OBLIGATION` | `{obligation_id, seconds}` | clamped to `[min(min_chunk, current), current]` (§6.5) |
| `DROP_OBLIGATION` | `{obligation_id}` | FLOATING or PARKED |
| `PROMOTE_OBLIGATION` | `{obligation_id}` | PARKED and floating count < max_floating |
| `TRIAGE_DISPOSE` | `{obligation_id, action: keep\|shrink\|drop\|promote, seconds?}` | triage open; not already dispositioned this day; explicit out-of-range seconds rejected (§10.1) |
| `DEFER_TRIAGE` | `{}` | triage open; once per day |
| `SET_QUIET_MODE` | `{enabled: bool}` | §5.5 semantics |
| `SET_RECURRING_CHECK` | `{enabled, label?, interval_seconds?}` | interval 900–43200 |
| `ACK_RECURRING_CHECK` | `{}` | check enabled |
| `SET_SETTING` | `{key, value}` | §3.5 ranges + cross-validation |
| `SHOW_SURFACE` / `HIDE_SURFACE` | `{surface: main\|pill\|checkin}` | engine acks; visibility is shell-side (DEVIATIONS #16) |
| `QUIT` | `{}` | stamps the case-2 heartbeat if ACTIVE (§11) |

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

Surface-only names (never persisted to the event log): `STATE_SNAPSHOT`,
`BLOCK_UPDATED`, `RETURN_PROMPT_REQUIRED`, `TRIAGE_REQUIRED`, `ERROR`.
Everything else is also an append-only log row (§3.4).

Key payloads:

* `PING_EMITTED`: `{title, elapsed_live, remaining_seconds, overtime}`
* `RETURN_PROMPT_REQUIRED`: `{span_seconds, claimable, offer_claim, offer_postpone}`
* `IDLE_RETURN_PROMPTED`: `{span_seconds, claimable, state}`
* `RETURN_PROMPT_ANSWERED`: `{action: claim_idle|keep_paused, auto, idle_span_seconds?, presence_seconds?}`
* `PING_RESPONDED`: `{disposition: still_on_it|snooze|pause|postpone|complete|drop|idle|suspend|quiet_mode|auto_snooze, auto}`
* `IDLE_DETECTED`: `{reason: idle_threshold|os_suspend|recovery, span_seconds?, downtime_seconds?}`
* `AUTO_PAUSED`: `{remaining_ping_seconds, reason?}`
* `OVERTIME_STARTED`: `{elapsed_live, planned_seconds}`
* `TRIAGE_REOPENED`: `{trigger: timer|main_window_open|startup_recovery}`

## Snapshot (§10.3)

`get_snapshot` (shell) / `{"cmd":"snapshot"}` (CLI) returns the full state
with computed values and an interpolation anchor:

```json
{
  "as_of_ts": "…", "boottime_mono": 123456,
  "day": null | { "id", "started_at", "status", "day_elapsed_seconds",
                  "triage_required", "triage_deferred", "triage_completed_at" },
  "block": null | { "id", "title", "state", "planned_seconds", "elapsed_live",
                    "remaining_seconds", "ping_interval_seconds", "prewarn_seconds",
                    "next_ping_in_seconds", "ping_outstanding", "overtime_started",
                    "auto_paused", "pending_idle_span_seconds", "can_claim_idle",
                    "return_prompt_pending", "idle_onset_active" },
  "floating": [ { "id", "title", "remaining_seconds", "remaining_minutes",
                  "postpone_count", "state", "repetition_flag" } ],
  "parked": [ …same… ],
  "quiet_mode": false,
  "recurring_check": null | { "label", "interval_seconds", "enabled",
                             "next_due_at", "notice_pending" },
  "stats": { "blocks_completed", "blocks_postponed", "obligations_floating",
            "total_obligation_minutes" },
  "settings": { "…all §3.5 keys…" }
}
```

Rendering rules: while `state === "ACTIVE"`, interpolate
`elapsed_live += (now − as_of_ts receipt)` using a **monotonic** anchor
(`performance.now()` in webviews, never wall `Date`); when not ACTIVE,
display the frozen value. Never render a stale checkpoint (§10.3).

## History (§9.4)

`get_history({event_type: string|null, limit, offset})` →
`{ rows: [{id, ts, type, entity_id, payload}], total }`, newest first,
append-only (no update/delete paths exist in the engine).
