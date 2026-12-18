# Changelog

All notable changes to this project are documented here. The format follows
Keep a Changelog; versions follow the workspace `version`.

## [0.1.1] — 2026-12-18

Review-fix release: Windows build blockers and §9/shell compliance gaps found
in the external code review. All engine behavior is unchanged (82/82 tests
pass); every change is either a platform fix or shell wiring.

### Fixed — Windows build blockers

- **engine/clocks.rs — LNK2019 `__imp_QueryInterruptTime`**:
  `QueryInterruptTime` is exported by kernelbase.dll (import lib mincore),
  not kernel32, so every MSVC link of the engine and CLI failed.
  Both interrupt-time functions are now resolved at runtime via
  `GetModuleHandleA`/`GetProcAddress` (kernel32's loader pair), which needs
  no import lib and behaves identically under MSVC and GNU. A missing
  export (pre-Win7/8) degrades to the documented "suspend detection
  unavailable" mode instead of fabricating a clock.
- **engine/clocks.rs — `SYSTEM_BOOT_ENVIRONMENT_INFORMATION` layout**:
  the struct was `{ firmware_type, boot_identifier }` (20 bytes) — the real
  kernel layout is `{ BootIdentifier (GUID, 16), FirmwareType (u32),
  BootFlags (u64) }` (32 bytes, BootIdentifier first). The old buffer
  failed `NtQuerySystemInformation(90)` with
  `STATUS_INFO_LENGTH_MISMATCH`, silently disabling same-boot crash
  recovery on Windows. Layout fixed + a compile-time 32-byte assertion.
- **shell/idle.rs — `GETLASTINPUTINFO` does not exist in windows-sys
  0.59** (the struct is `LASTINPUTINFO`), and the 49.7-day wrap bug: idle
  was computed as `GetTickCount64() − dwTime`, mixing a 64-bit counter with
  a 32-bit tick-domain stamp. Both operands now come from the 32-bit
  `GetTickCount` domain with `wrapping_sub`, which is correct for the whole
  OS uptime.
- **shell/platform.rs — HWND casts**: `GetWindowLongPtrW`/
  `SetWindowLongPtrW` take `HWND = *mut c_void` in windows-sys 0.59; the
  code cast through `isize` (latent 32-bit truncation hazard). Now the
  tauri `hwnd().0` pointer flows straight through.

### Fixed — single-instance / lifecycle

- **shell/main.rs — second launch never surfaced the main window (T40)**:
  the advisory lock ran before `tauri-plugin-single-instance` could notify
  the running instance. Order is now: plugin (registered first) → setup →
  advisory lock → SQLite open; a second process exits during plugin init
  before touching the lock, and the running instance surfaces + recreates
  its main window. The lock lives in managed state for the process
  lifetime (§2.1 fail-fast backstop preserved).
- **shell/main.rs — AC #12 main-window unload**: closing the main window
  now destroys it (tearing down the WebView2 helpers) instead of hiding;
  the next user-initiated open (tray, second launch) re-creates it with
  the original geometry. `RunEvent::ExitRequested` (last-window close) is
  prevented so the engine stays tray-resident; tray `Quit` still exits.

### Fixed — spec compliance (shell & UI)

- **§5.2 / T7 focus hotkey**: `focus_non_activating` now captures
  `GetForegroundWindow()` before clearing `WS_EX_NOACTIVATE` /
  `set_focusable(true)`; `Focused(false)` (wired per-window in setup) and
  surface dismissal both restore `WS_EX_NOACTIVATE`, `set_focusable(false)`
  and hand focus back to the captured HWND. Re-pressing the chord does not
  capture the check-in window itself.
- **§9.3 OS notification fallback**: `PING_*` / `RETURN_PROMPT_REQUIRED`
  now attempt `w.show()`; on failure or a locked session the shell fires a
  passive OS notification (`tauri-plugin-notification`) and re-attempts the
  surface at 1 Hz until the prompt is answered or the session unlocks
  (≤ 2 s reaction). Session-lock probe on Windows via `OpenInputDesktop`.
- **§3.5 / §5.2 snooze**: hotkeys, the check-in button label, button click
  and `Esc` all read `settings.default_snooze_seconds` (label shows the
  human duration); nothing hardcodes 300 s anymore.
- **§9.1 tray icons in packaged builds**: the five tray PNGs are embedded
  via `include_bytes!` (no CWD-relative paths); icon decode failures fall
  back to the app icon.
- **§7.2 past-24h day duration**: the tray tooltip shows
  `Timekeeper — day at 27h 05m` once a day is older than 24 h
  (write-once per text change).
- **§13.12 monitor unplug/replug**: a 1 Hz check moves the pill and
  check-in windows to a live monitor (primary at origin preferred,
  top-right anchor) when their position lands outside every connected
  monitor — inside the 2 s bound on all platforms, not just Windows.

### Fixed — additional compile/consistency errors found while verifying

- **shell/hotkeys.rs**: global-hotkey 0.7's real API is
  `hotkey::{Code, HotKey, Modifiers}` (no root `KeyCode`), and
  `register()` returns `Result<()>` with the id on the `HotKey` — the old
  code did not compile on any platform.
- **shell/idle.rs**: x11rb needs the `screensaver` cargo feature; the
  query is `screensaver_query_info(root)` against the root-window drawable
  and the idle field is `ms_since_user_input` (not `info.idle`).
- **shell/tray.rs**: `tauri::image::Image::from_bytes` requires the
  `image-png` tauri feature (now enabled).
- **ui/main.html settings form**: every numeric range now mirrors the
  engine's `set_key` clamps exactly (out-of-range values previously made
  `SET_SETTING` fail from the UI); `idle_autopause` is a seconds field
  (120–7200), not a boolean; hotkey inputs accept full chord strings
  (`maxlength` raised, engine defaults mirrored, hints updated).

### Verification (this round)

- `cargo test --workspace` — **82/82 engine tests pass** (host: Linux).
- `cargo check` of the shell on Linux — clean (webkit2gtk pkg-config
  metadata stubbed for the check; system libs remain a Linux *runtime*
  prerequisite).
- **Windows signature harness** (shipped in-repo at `tools/`, see its
  README): the real `cfg(windows)` sources (clocks.rs Windows module,
  idle.rs `windows_idle`, session.rs `windows_locked`, platform.rs HWND
  paths) are copied with their cfg gates widened to a cargo feature and
  type-checked on the Linux host against the actual windows-sys 0.59
  crate, whose `link!` macros expand to signature-identical extern
  declarations on non-Windows hosts.
  This validates every struct/field/constant/signature the review found
  wrong before. It does not validate linking (nothing links under check)
  or runtime behavior — those stay O1 items on real Windows hardware.
- The engine now references only kernel32 (`GetModuleHandleA`,
  `GetProcAddress`) and ntdll (`NtQuerySystemInformation`) — import libs
  present in every MSVC/mingw toolchain, so the LNK2019 class cannot
  recur through new APIs.

### Known gaps (updated)

- Shell runtime verification on real Windows/macOS hardware remains open
  (docs/O1_SPIKE.md): S3/Modern-Standby clock divergence, NSPanel hook,
  `WM_MOUSEACTIVATE` subclassing, single-instance IPC, session-lock probe.
- §9.3 interactive toast actions (registerActionTypes + onAction) require
  the JS plugin surface in a packaged build; v1 ships the spec-sanctioned
  passive notification + re-attempt path (DEVIATIONS.md #20).

## [0.1.0] — 2026-12-18

Initial implementation against **TK-DESIGN-001 v1.5.4** ("Final — Ready for
O1 Spike") and **TK-DECISIONS-001 v1.5.4**.

### Added

**Engine (`timekeeper-engine`)**
- Rolling day lifecycle with explicit `WAKE`/`SLEEP` intents; no
  calendar-midnight reset (spec §7, ADR-012).
- Single-slot block state machine: `PENDING → ACTIVE ⇄ PAUSED`,
  `ACTIVE → PENDING_REENTRY`, terminal `COMPLETED / POSTPONED / DROPPED`
  (§4), with the full §14.2 `BlockState × Intent` matrix enforced.
- Count-up timer with live `elapsed_live` derivation, overtime latch with
  one `OVERTIME_STARTED` per upward crossing, non-alarm overtime semantics
  (§5.4, ADR-005).
- Ping scheduling with the atomic deadline triple (wall + boottime +
  in-memory mono), passive pre-warning with per-deadline dedupe token and
  the never-late skip rule (T31), timeout re-emit ≤ 2 then auto-snooze (§5).
- Postpone → obligation queue: cap with PARKED overflow (never rejected),
  shrink with `min(min_chunk, current)` floor, promote-only re-entry,
  `min_chunk` drop rule, lineage `SUPERSEDED / REVERTED` resolution, and
  the §6.7 repetition signal (§6).
- Day-start triage: mandatory disposition pass, empty-set completion stamp,
  one deferral per day with timer- and main-window-open reopen paths,
  badge-only `TRIAGE_REOPENED` semantics (§6.8, ADR-011/028).
- Idle detection with the idle-anchor quadruple, debounce, threshold →
  `PENDING_REENTRY` with pre-threshold rollback, autopause, return prompts
  with the claim window `[idle_threshold, idle_autopause]`, presence
  accumulator with timeout/re-idle auto-disposition (§8, ADR-013/031).
- OS suspend routing via the `boottime − uptime` divergence seam (documented
  deviation from the preferred explicit power events; see DEVIATIONS.md).
- Dual monotonic clock abstractions (uptime / boottime) with Linux, macOS
  and Windows implementations + a fully controllable `SimClocks` for tests
  (§2.4).
- Heartbeat checkpointing: three-case atomic stamp order, boot-ID-guarded
  monotonic crash downtime, wall fallback with `≥ 0` clamp (§11, ADR-023).
- Startup recovery for `ACTIVE` / `PENDING_REENTRY` (including preserved
  mid-prompt claim windows, T52) / `PAUSED(auto)` blocks and the §11
  immediate presence check (T42).
- Persisted intent dedup table (`E_IDEMPOTENT_REPLAY` ≥ 60 s window,
  success-equivalent semantics), append-only event log, WAL with
  FULL/NORMAL durability split, forward-only migrations (§3, §11).
- Settings model with §3.5 ranges, cross-validation, hotkey uniqueness
  (`E_HOTKEY_CONFLICT`), and the §5.3 dev-bounds-bypass feature guarded by
  `compile_error!` in release builds.
- Optional single recurring check module with passive notice, ping-priority
  wait, ack-advancement and WAKE re-anchoring (§3.6, ADR-017).

**CLI (`timekeeper-cli`)**
- Headless JSON-lines driver: intent envelopes in, acks/errors and engine
  events out; 1 Hz background tick; optional `--idle-file` for scripted
  idle input; `QUIT` case-2 heartbeat before exit.

**Shell (`timekeeper-shell`)** *(source-complete, not compiled here)*
- Tauri v2 Option A surfaces: main window (Today / History / Settings +
  triage modal), always-on-top non-activating pill, check-in/return-prompt
  surface, tray with five icon states (O3).
- Single-instance plugin + OS advisory lock acquired before SQLite open,
  never deleted on exit (§2.1).
- Global hotkeys: `Ctrl+Shift+Alt+1..5` disposition chords (Cmd on macOS),
  focus chord, pill-toggle chord; held-key repeat suppression (§5.2,
  ADR-021/029).
- OS idle sources: `GetLastInputInfo` (Windows), `CGEventSource` (macOS),
  X11 MIT-SCREEN-SAVER via x11rb (Linux; Wayland degrades to `None`).
- Platform hooks: `WS_EX_NOACTIVATE` (+ focus-hotkey toggle) on Windows,
  `NSPanel` nonactivating style on macOS — O1 verification required.
- Notification fallback scaffold via `tauri-plugin-notification` (§9.3).

**Frontend (`ui/`)** — plain HTML/CSS/JS, no build step
- Calm, non-punitive design system (no red, no streaks, no confirmations);
  interpolated 1 Hz count-up timers anchored to monotonic receipt time;
  triage modal with Keep/Shrink/Drop/Promote; obligation queue with
  repetition affordance; full settings form with inline validation errors.

**Tests**
- §14.2 exhaustive `BlockState × Intent` matrix (84 cells).
- 40+ spec regression tests mapped T1–T56 (engine-simulable subset; see
  docs/TESTING.md for the shell-level remainder).
- Property-based randomized traces (seeded, crash-injected) asserting the
  §14.2 time-conservation partition and monotonicity invariants.

**Docs**
- `docs/DEVIATIONS.md` — every place the implementation reads the spec
  differently, with reasoning and revisit triggers.
- `docs/ARCHITECTURE.md`, `docs/IPC.md`, `docs/TESTING.md`,
  `docs/O1_SPIKE.md`, `docs/ENVIRONMENT.md`, per-crate READMEs.

### Known gaps (honest)
- The shell crate is **not compile-verified** in this environment (missing
  webkit2gtk / Windows SDK); treat it as spike-ready source, not shipping
  code. All O1 items (docs/O1_SPIKE.md) remain open.
- `SHOW_SURFACE` / `HIDE_SURFACE` intents are engine no-op acks; the shell
  handles visibility directly (documented in docs/IPC.md).
- macOS `NSPanel` hook and Windows `WM_MOUSEACTIVATE` subclassing are O1
  spike items (ADR-025 explicitly allows the style-flag-first approach).
