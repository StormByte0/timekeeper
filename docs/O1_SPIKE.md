# O1 spike — pre-release verification checklist

Spec §15 (and the ADR revisit triggers) define what must be verified on
real hardware before a v1 release. This file is the working checklist.
Items marked **ENGINE-VERIFIED** are already proven by the automated suite;
items marked **SIG-VERIFIED** (since v0.1.1) have their `cfg(windows)` code
type-checked against the real windows-sys 0.59 signatures by the in-repo
`tools/win-sig-check` harness (see DEVIATIONS #24) — that
proves names, types, constants and signatures, but not runtime behavior;
everything else requires a desktop environment with the Tauri toolchain.

## O1 — Option A focus, memory, and Windows primitive verification

* [ ] `WebviewWindow` + `set_focusable(false)` + `WS_EX_NOACTIVATE`
      (`apps/timekeeper-shell/src/platform.rs`) does not steal focus on
      appearance **or on click** — T6. If clicks activate the WebView2
      child HWND, add the `WM_MOUSEACTIVATE → MA_NOACTIVATE` subclass
      (ADR-025 explicitly reserves this as the "if needed" hook).
* [ ] Focus hotkey (`Ctrl+Shift+Alt+Space`) on Windows: captures previous
      foreground HWND → clears `WS_EX_NOACTIVATE` → focuses check-in →
      restores style **and** returns focus to the previous window on
      blur/dismiss — T7. (`platform.rs::focus_non_activating`/`restore_non_activating`
      implement the full capture → toggle → blur/dismiss restore cycle since
      v0.1.1, wired to `WindowEvent::Focused(false)` and `hide_surface`;
      the on-device behavior check is the spike deliverable.)
* [ ] `msedgewebview2.exe` helper processes terminate when all webviews
      unload; engine-only private working set ≤ 25 MB; pill-visible
      ≤ 120 MB after 10 min of active use — AC #12. (v0.1.1: main-window
      close now destroys the window so the helpers CAN unload; measure.)
* [ ] `QueryUnbiasedInterruptTime` vs `QueryInterruptTime` divergence across
      S3 / Modern Standby matches `CLOCK_MONOTONIC` vs `CLOCK_BOOTTIME`
      semantics (the engine's suspend-detection seam, DEVIATIONS #4).
      **ENGINE-VERIFIED** at logic level with `SimClocks`; the Windows API
      pair (resolved at runtime from kernelbase/kernel32 — DEVIATIONS #18,
      `SIG-VERIFIED`) needs the on-device check.
* [ ] `NtQuerySystemInformation(SystemBootEnvironmentInformation = 90)`
      `BootIdentifier` UUID — `clocks.rs` Windows implementation
      (**SIG-VERIFIED**: 32-byte `{ BootIdentifier, FirmwareType, BootFlags }`
      layout + a compile-time size assertion since v0.1.1; needs the
      on-device check).
* [ ] Single instance: second launch fails fast via the advisory lock
      without a second SQLite writer, and surfaces the main window as a
      user-initiated open — T40 (§2.1). (v0.1.1: plugin-registered-first
      ordering — the second process exits in plugin init before touching
      the lock; the running instance runs the §6.8 hook and surfaces/recreates
      its main window.)
* [ ] §9.3 fallback: passive OS notification fires when the check-in surface
      cannot be shown (locked session / no display) and the surface re-attempts
      at 1 Hz after unlock; the Windows `OpenInputDesktop` lock probe
      (session.rs, **SIG-VERIFIED**) needs the on-device check.
* [ ] §13.12: unplug/replug repositions pill + check-in within 2 s (the 1 Hz
      `ensure_surfaces_on_live_monitors` poll is in place; verify on a
      multi-monitor desktop).

## O2 — cross-platform idle + hotkey parity

* [ ] Windows: `GetLastInputInfo` (idle.rs) reads as expected across
      lock screens; `MOD_NOREPEAT`/repeat suppression behavior for chords.
* [ ] macOS: `CGEventSourceSecondsSinceLastEventType` idle; `Cmd+Shift+Alt`
      chords; `NSPanel` nonactivating style (platform.rs) + notification
      center onboarding consent.
* [ ] Linux X11: x11rb MIT-SCREEN-SAVER idle; global hotkeys via XGrabKey
      path (the `global-hotkey` crate handles this — verify).
* [ ] Linux Wayland: documented degraded mode confirmed — idle `None`
      (engine keeps suspend detection via clock divergence; manual pause
      still works), no global hotkeys.

## O3 — tray icon states

* [x] Five states generated: `icons/tray-{idle,active,ping,paused,triage}.png`
      (calm, no red — regenerated via `scripts/gen_icons.py`).
* [ ] Confirm visibility at 1×/2× DPI on all three platforms.

## O4 / O5 — default tuning during dogfooding

* [ ] `reentry_grace_seconds = 60` and `min_chunk = 60` confirmed against
      first dogfooding pass (O4).
* [ ] `heartbeat_interval_seconds` 15 vs 30 — write cost vs crash-loss
      tolerance on the target hardware (O5).

## T-series requiring hardware (not engine-testable)

* T6 / T7 — surface focus behavior (see O1).
* T40 — single instance (see O1).

## Build gates before any release

```sh
cargo test -p timekeeper-engine        # must be green (82 tests)
cargo clippy -p timekeeper-engine --all-targets   # no warnings
cargo fmt --check
cd apps/timekeeper-shell && cargo build && cargo clippy   # after O1 env setup
```

## Scripted hardware-adjacent check available today

The CLI can already exercise the engine against **real clocks and a real
SQLite file** on any machine, which catches clock/platform issues the
in-memory suite cannot (e.g. real `CLOCK_BOOTTIME` behavior on suspend):

```sh
./target/debug/timekeeper-cli --db /tmp/tk-spike.db run
# feed it: WAKE → CREATE_BLOCK → START_BLOCK → watch the 1 Hz tick thread
# suspend the machine mid-block → relaunch → inspect recovery via snapshot
```
