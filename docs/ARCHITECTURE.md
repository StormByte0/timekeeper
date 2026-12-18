# Architecture

How the pieces fit, with traceability into TK-DESIGN-001. Companion docs:
[DEVIATIONS.md](DEVIATIONS.md) (where we differ and why),
[IPC.md](IPC.md) (surface contract), [TESTING.md](TESTING.md).

```
┌──────────────────────────── Desktop process (single OS process, §2.1) ─────────────────────────────┐
│                                                                                                      │
│  Surfaces (Tauri v2 WebviewWindows, Option A — ADR-025/030)        Engine thread (sole writer)        │
│                                                                                                      │
│  ┌──────────┐ ┌──────────┐ ┌──────────────┐        intents          ┌──────────────────────────────┐   │
│  │  main     │ │  pill    │ │  check-in    │ ───────────────────────▶ │  Engine                     │   │
│  │  window   │ │ (always  │ │ surface      │   {intent_id, name,      │  · day/block state machine  │   │
│  │ (tabs +   │ │ on top,  │ │ (ping +      │    payload} (§10)       │  · ping/prewarn scheduler   │   │
│  │  triage)  │ │ non-     │ │ return       │ ◀──────────────────────  │  · obligation queue/triage  │   │
│  └──────────┘ │ activating│ │  prompt)     │   events (§10.2)         │  · idle + suspend routing  │   │
│               └──────────┘ └──────────────┘                          │  · heartbeat + recovery    │   │
│  ┌──────────┐                                                        │        │ SQLite (WAL)      │   │
│  │  tray     │                                                        │        │ sole-writer       │   │
│  └──────────┘                                                        └────────┴──────────────────┘   │
│   Global hotkeys · OS idle source · advisory lock (before SQLite open, §2.1) · notifications         │
└──────────────────────────────────────────────────────────────────────────────────────────────────────┘
```

## Layering

1. **`timekeeper-engine`** — pure core, no GUI/OS deps beyond the two
   monotonic clocks (§2.4). Owns SQLite (WAL, FULL for events/transitions,
   NORMAL for heartbeats/idle onsets, §11). Everything flows through
   `Engine::dispatch` (idempotent intents, §10) or the internal
   `Engine::tick` (time-driven transitions: pings, idle thresholds,
   suspend divergence, triage reopen, recurring checks). This is the layer
   the 82-test suite exercises.

2. **`timekeeper-cli`** — a process boundary around the engine: JSON-lines
   in (intents + control commands), JSON-lines out (acks, errors, engine
   events), 1 Hz background tick, optional `--idle-file` for scripted idle.
   This is the ADR-003 "week-1 daemon" shape: fast iteration, any tool can
   drive it, and it proves the transport contract is engine-complete.

3. **`timekeeper-shell`** — the shipping shape (ADR-003/016): Tauri v2,
   single process, engine on a background thread. The shell *never* writes
   engine state; it forwards intents and mirrors engine events into the
   webviews (`tk://event`, `tk://block_updated`) plus tray/hotkey/idle/notification
   integration. Advisory lock + single-instance plugin enforce §2.1 before
   SQLite opens.

4. **`ui/`** — plain HTML/CSS/JS per ADR-025 "single cross-platform
   frontend": `main.html` (Today/History/Settings + triage modal),
   `pill.html`, `checkin.html` (ping + return-prompt layouts). No build
   step; `withGlobalTauri` exposes `invoke`/`listen` to plain scripts.
   Timers interpolate at 1 Hz from monotonic anchors (§5.4) — the webviews
   never read the wall clock.

## Key invariants (where they live)

| Invariant (spec) | Enforced by |
|---|---|
| Sole writer (ADR-004) | `Store` is private to the engine crate; every mutation goes through `Engine::dispatch`/`tick` transactions |
| At most one OPEN day (§3.1) | `WAKE` precondition + single-row update inside one transaction |
| At most one slot block (§3.2) | `CREATE_BLOCK`/`SCHEDULE_OBLIGATION` slot precondition; every terminal transition clears the in-memory slot |
| Ping triple / idle quadruple atomicity (§3.2) | `set_ping_deadline` / `clear_ping_deadline` / `set_idle_onset` / `clear_idle_anchors` are the only writers; each persists wall+boottime and mirrors both monos together |
| `elapsed_live` is the live value (§3.2) | `Engine::elapsed_live()` is the only live derivation; persisted fields are checkpoints; obligation creation takes an explicit pre-stamp capture (DEVIATIONS #3) |
| No double-apply on crash (§11) | Dedup row written in the same transaction as the intent's effects; failures roll both back |
| No auto-scheduling (ADR-009) | Only `SCHEDULE_OBLIGATION` creates blocks from obligations; no code path writes a ping deadline without a user intent or the §4.2 tick rules |
| Non-punitive UX (P6) | Engine has no confirmation paths for drops (ADR-010); UI palette contains no red/alarm styling by construction (CSS audit in the frontend) |

## Clock model (§2.4)

* **uptime monotonic** (excludes suspend): live elapsed accumulation,
  rollback deltas, presence accumulation.
* **boottime monotonic** (includes suspend): idle spans across suspend,
  ping deadlines, `last_heartbeat_boottime` for crash downtime.
* **wall clock (UTC)**: persisted timestamps, day boundaries, event log,
  with all recovery deltas clamped `≥ 0`.
* **boot UUID**: reboot detection during recovery (§11).

Suspend during a run is detected by the `boottime − uptime` divergence
(DEVIATIONS #4); a process crash is detected at `Engine::open` via the
boot-ID-guarded heartbeat comparison (§11). The `SimClocks` test double can
advance, suspend, jump the wall clock and reboot independently — which is
how T36–T47 style scenarios are tested deterministically.

## Data flow for a ping

```
tick (1 Hz) ──▶ prewarn point reached? ──▶ persist dedupe token, PREWARN_EMITTED ──▶ outbox
            ──▶ deadline reached? ───────▶ ping_outstanding = true, PING_EMITTED ──▶ outbox ──▶ checkin window shows
user ──▶ STILL_ON_IT intent ──▶ dispatch (txn) ──▶ clear flag, new deadline triple, PING_RESPONDED ──▶ outbox ──▶ windows + tray refresh
```

The engine never decides *which* window shows anything; it appends events
and state, surfaces decide presentation.

## Directory notes

* The workspace **excludes** `apps/timekeeper-shell` deliberately: the
  engine's `cargo test` must not resolve Tauri's dependency graph. The shell
  is a standalone cargo project with its own lockfile.
* `docs/spec/` holds the two source documents verbatim; they are the normative
  reference for this codebase and are referenced by section throughout.
