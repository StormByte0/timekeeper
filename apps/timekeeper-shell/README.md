# timekeeper-shell

The Timekeeper desktop shell — **Tauri v2**, Option A per ADR-025/030: all
surfaces are `WebviewWindow`s sharing one cross-platform HTML/CSS/JS
frontend, with thin OS hooks for non-activating behavior.

> **Verification status — read first.**
> This crate type-checks (`cargo check`) on Linux in the dev environment;
> the `cfg(windows)` blocks are additionally **signature-verified** against
> the real windows-sys 0.59 via the in-repo [`tools/win-sig-check`](../../tools/win-sig-check/README.md)
> harness (DEVIATIONS #24)
> — every struct name, field, pointer type and constant, the exact class of
> bug the external review caught. It has NOT been compiled with an MSVC/mingw
> linker nor executed on a display server here — before shipping, walk
> [docs/O1_SPIKE.md](../../docs/O1_SPIKE.md): T6/T7 focus behavior on real
> hardware, the Windows clock pair across S3/Modern Standby,
> single-instance IPC, and the memory budgets.

## Layout

```
timekeeper-shell/
├── Cargo.toml            # standalone workspace (own lockfile — see below)
├── tauri.conf.json       # three windows: main (940×680), pill (290×72),
│                         #   checkin (380×240); withGlobalTauri = true
├── capabilities/         # Tauri permissions incl. start-dragging
├── icons/                # app icon + 5 tray states (scripts/gen_icons.py)
├── src/
│   ├── main.rs           # single-instance plugin → lock → engine → 1 Hz tick loop
│   ├── commands.rs       # §10 IPC: dispatch_intent / snapshot / history / surfaces
│   ├── tray.rs           # §9.1 tray + O3 icon states + §7.2 past-24h tooltip
│   ├── hotkeys.rs        # §5.2 chords, repeat suppression, chord parser
│   ├── idle.rs           # §8.1 OS idle (GetLastInputInfo / CGEventSource / X11)
│   ├── platform.rs       # §9.2/9.3 hooks + §5.2 focus capture/restore
│   ├── session.rs        # §9.3 session-lock probe (OpenInputDesktop)
│   ├── notify.rs         # §9.3 passive OS-notification fallback
│   └── lock.rs           # §2.1 advisory lock before SQLite open
└── ui/                   # plain HTML/CSS/JS frontend (no build step)
    ├── main.html         # Today / History / Settings + triage modal
    ├── pill.html         # always-on-top pill
    ├── checkin.html      # ping + return-prompt surface
    ├── js/tk.js          # shared: invoke/dispatch/listen/timer interpolation
    └── css/…
```

## Why it is not in the root workspace

Tauri's dependency graph is huge; keeping it out of the root lockfile means
`cargo test -p timekeeper-engine` never resolves hundreds of UI crates.
Build it from this directory.

## Platform prerequisites

* **Linux (X11/XWayland)**: `libwebkit2gtk-4.1-dev build-essential
  libssl-dev libgtk-3-dev libayatana-appindicator3-dev librsvg2-dev`
  (Wayland runs in the documented degraded mode: no global hotkeys, idle
  source returns `None` — the engine still detects suspend).
* **Windows**: WebView2 runtime + MSVC.
* **macOS**: Xcode CLT, macOS 12+.
* **Transparency note**: the pill window uses `transparent: true`; on
  macOS this needs Tauri's `macOSPrivateApi` option — enable it in
  `tauri.conf.json` if the pill must be translucent on macOS (it changes
  the notarization story), or keep it opaque there.

## Build & run

```sh
cargo run              # dev
cargo tauri build      # installers (needs tauri-cli)
```

## What lives where (responsibility seams)

* The **shell never writes engine state** — every mutation is an intent via
  `commands::dispatch_intent` (ADR-004 sole-writer invariant). Tray menu
  items and hotkey chords dispatch the same intents the webviews do.
* The **engine never decides presentation** — it emits §10.2 events; the
  shell forwards them to windows (`tk://event`), shows the check-in window
  on `PING_EMITTED`/`RETURN_PROMPT_REQUIRED`, and swaps tray icons per
  snapshot state.
* Window visibility is shell-owned (`show_surface`/`hide_surface`
  commands); `SHOW_SURFACE`/`HIDE_SURFACE` intents are engine no-op acks
  (DEVIATIONS #16).

## Known v1 simplifications (tracked in O1)

* Hotkey events are polled on the 1 Hz tick thread (≤ 1 s latency; §5.2
  sets no requirement — see DEVIATIONS #15).
* Hotkey re-registration requires an app restart after `SET_SETTING`
  (chord changes are typed as full chord strings, e.g.
  `Ctrl+Shift+Alt+Space`).
* The focus-hotkey HWND capture/restore is implemented (T7 wiring):
  capture on hotkey, restore on `Focused(false)` and dismissal. On-device
  behavior is the remaining spike deliverable.
* The macOS `NSPanel` conversion is written as the documented style-mask
  approach; O1 must confirm or replace it with the `object_setClass` swap.
* The §9.3 fallback ships the **passive** notification + 1 Hz surface
  re-attempt (DEVIATIONS #20); interactive action buttons
  (`registerActionTypes`) need a packaged build to verify.
