# Timekeeper

A local, desktop-resident timekeeper for ADHD-friendly timekeeping:
a **rolling day** (wake-anchored, never midnight-bound), **one active focus
block** with a count-up timer, **periodic check-in pings** with a soft
pre-warning, and a **capped queue of movable obligations** created when you
postpone — nothing is ever silently scheduled for you.

Implemented against **TK-DESIGN-001 v1.5.4**, the v2 expansion
**TK-DESIGN-002 v2.0** (routines, untimed blocks, periodic alerts,
checklists, queue capture — with the negotiated resolutions recorded in
`docs/TK-V2-REVIEW.md`) and its rationale record
**TK-DECISIONS-001** (both archived under [`docs/spec/`](docs/spec/)).
Every deviation from the spec is recorded with its reasoning in
[`docs/DEVIATIONS.md`](docs/DEVIATIONS.md).

## What's in this repo

| Crate | What it is | Status |
|---|---|---|
| [`crates/timekeeper-engine`](crates/timekeeper-engine) | The sole-writer core: day/block state machine, ping scheduling, obligation queue, idle detection, crash recovery, SQLite persistence — plus all v2 features: routine templates/instances with CLOCK / AFTER_WAKE / WIND_DOWN anchors, untimed & SKIP_CLEAN blocks, periodic alerts, checklists, anytime queue capture and atomic switch flows. UI-free, shell-free. | **Compiles + 96 tests green**: all 82 v1 tests (zero behavioral edits; deprecated recurring-check shims keep the old contract alive) and the full v2 suite T57–T70, incl. the schema v1→v2 migration test built over a hand-made v1 database. Windows clock/linkage fixed in v0.1.1 — the interrupt-time pair is resolved at runtime, so MSVC/mingw links without mincore. |
| [`crates/timekeeper-cli`](crates/timekeeper-cli) | Headless JSON-lines driver for the engine — the "week-1 daemon" prototyping shape blessed by ADR-003. | **Compiles + smoke-tested** |
| [`apps/timekeeper-shell`](apps/timekeeper-shell) | Tauri v2 desktop shell: tray, always-on-top pill, non-focus-stealing check-in surface, global hotkeys, OS idle integration, platform hooks. | **Compiles** (`cargo check`, Linux host with stub pkg-config metadata); the `cfg(windows)` paths are signature-verified against the real windows-sys 0.59 by the in-repo [`tools/win-sig-check`](tools/win-sig-check/README.md) harness. Runtime verification on real Windows/macOS hardware is the remaining O1 spike work (docs/O1_SPIKE.md). |

## Quick start

```sh
# 1. Rust toolchain (or: scripts/setup-env.sh)
curl -o rustup-init https://static.rust-lang.org/rustup/dist/$(rustc -vV | sed -n 's/host: //p')/rustup-init
./rustup-init -y --profile default

# 2. Engine + CLI: build, test, lint
cargo build && cargo test && cargo clippy --all-targets

# 3. Drive the engine headlessly (JSON in, JSON out)
./target/debug/timekeeper-cli --db target/demo.db run
```

Then feed it intents:

```json
{"intent_id": "…uuid…", "name": "WAKE", "payload": {}}
{"intent_id": "…uuid…", "name": "CREATE_BLOCK", "payload": {"title": "Deep work", "planned_seconds": 1500}}
{"intent_id": "…uuid…", "name": "START_BLOCK", "payload": {"block_id": "<from ack>"}}
{"cmd": "snapshot"}
```

See the [CLI README](crates/timekeeper-cli/README.md) for the full protocol.

### Desktop shell

```sh
cd apps/timekeeper-shell
cargo run            # dev build (platform prerequisites in its README)
cargo tauri build    # installers
```

## Design principles (from TK-DECISIONS-001)

1. The future has weak pull — the app makes time **present-tense and
   perceptible** (the pill, the count-up timer).
2. The day is **biological, not calendrical** — wake/sleep are explicit user
   intents; midnight is not a boundary.
3. Maintenance prompts are **time-based**, not need-based.
4. Interruption is not free — cues are soft, pre-warnings precede pings,
   nothing hard-stops.
5. **Shame is a churn mechanism** — no streaks, no confirmations on drop,
   no red, no "failure" framing anywhere.
6. **The user overrides the system** — zero auto-scheduling; the engine
   never places an obligation you did not ask for.
7. **Local-first** — no backend, no network, no telemetry.

## Repository layout

```
timekeeper/
├── Cargo.toml              # workspace: engine + cli (shell is standalone)
├── crates/
│   ├── timekeeper-engine/  # the core (see crates/timekeeper-engine/README.md)
│   └── timekeeper-cli/     # headless driver
├── apps/
│   └── timekeeper-shell/   # Tauri v2 app (Rust + plain HTML/CSS/JS frontend)
├── docs/
│   ├── spec/               # TK-DESIGN-001 + TK-DECISIONS-001 (source of truth)
│   ├── DEVIATIONS.md       # every spec deviation, with reasoning
│   ├── ARCHITECTURE.md     # how the pieces fit (with spec traceability)
│   ├── IPC.md              # intent / event contract for surface authors
│   ├── TESTING.md          # test suite ↔ spec test matrix
│   ├── O1_SPIKE.md         # pre-release verification checklist (spec §15)
│   └── ENVIRONMENT.md      # toolchain + environment notes
├── scripts/                # setup-env.sh, dev.sh, gen_icons.py
└── tools/                  # win-sig-check: type-checks cfg(windows) code off-Windows
```

## Status & honesty notes

* The **engine** is the deliverable core and is fully tested: the §14.2
  state × intent matrix is pinned exhaustively, 40+ spec regression tests
  (T-series) are implemented at engine level, and property-based randomized
  traces (with crash injection) assert the §14.2 conservation partition.
* The **shell** type-checks on Linux and its `cfg(windows)` blocks are
  signature-verified against the real windows-sys 0.59 by the in-repo
  `tools/win-sig-check` harness (see DEVIATIONS #24 and
  docs/O1_SPIKE.md). It has still not been *run* on Windows/macOS — the O1
  spike (S3 suspend behavior, NSPanel hook, focus/restore on real hardware,
  memory budgets) must pass before shipping.
* v0.1.1 fixed every Windows build blocker from the external review:
  the LNK2019 `QueryInterruptTime` link error (runtime `GetProcAddress`
  resolution), the 20-byte `SYSTEM_BOOT_ENVIRONMENT_INFORMATION` buffer
  (real layout is 32 bytes, `BootIdentifier` first), `LASTINPUTINFO` + the
  49.7-day `GetTickCount` wrap bug, and the `HWND` pointer casts. See
  [CHANGELOG.md](CHANGELOG.md).
* No license has been chosen yet — placeholder.

## Changelog

See [CHANGELOG.md](CHANGELOG.md).
