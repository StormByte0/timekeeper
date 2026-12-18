# win-sig-check — Windows signature harness

Type-checks the repo's `cfg(windows)` code paths on a **non-Windows host**
against the real windows-sys 0.59 crate. See `gen-win-sig.py` (next to this
directory) for how: the covered sources are copied into `src/gen/` with
their Windows cfg gates widened to the `wincheck` cargo feature, and
windows-sys's `link!` macros expand to signature-identical `extern`
declarations on non-Windows hosts.

## What it proves

Every struct name, field, pointer type, constant and function signature of:

| Generated module | Original source |
|---|---|
| `gen/clocks.rs` | `crates/timekeeper-engine/src/clocks.rs` — Windows clock module (runtime `QueryInterruptTime`/`QueryUnbiasedInterruptTime` resolution, 32-byte `SYSTEM_BOOT_ENVIRONMENT_INFORMATION` layout, `NtQuerySystemInformation(90)`) |
| `gen/idle.rs` | `apps/timekeeper-shell/src/idle.rs` — `GetLastInputInfo` + wrap-safe `GetTickCount` idle |
| `gen/session.rs` | `apps/timekeeper-shell/src/session.rs` — `OpenInputDesktop` session-lock probe |
| `gen/platform.rs` | `apps/timekeeper-shell/src/platform.rs` — `WS_EX_NOACTIVATE` toggling, `GetWindowLongPtrW`/`SetWindowLongPtrW`, foreground capture/restore |

This is the exact bug class caught in the v0.1.0 external review
(`GETLASTINPUTINFO` vs `LASTINPUTINFO`, `isize` HWND casts, 49.7-day
`GetTickCount64` wrap) — all of which compiled cleanly on Linux because the
Windows blocks were never compiled at all.

## What it does NOT prove

Linking (nothing links under `cargo check`) and runtime behavior
(S3/Modern-Standby divergence, focus semantics, tray rendering). Those stay
on the [O1 spike checklist](../../docs/O1_SPIKE.md).

## Run

```sh
python3 tools/gen-win-sig.py       # regenerate src/gen/ from the real sources
cd tools/win-sig-check
cargo check                          # must finish with no errors/warnings
```

The harness is intentionally NOT part of any workspace: it is a standalone
scratch crate with its own lockfile, excluded from the shipped builds.
`src/gen/` is generated output (gitignored); regenerate after touching any
covered source.
