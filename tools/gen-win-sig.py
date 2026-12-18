#!/usr/bin/env python3
"""Generate cfg-transformed copies of the shell/engine Windows code paths
into tools/win-sig-check/src/gen/ so they type-check on a non-Windows host.

The trick: `#[cfg(windows)]` is rewritten to
`#[cfg(any(windows, feature = "wincheck"))]` (and every predicate that
mentions `windows` is widened the same way), so with the `wincheck` feature
enabled the Windows-only blocks compile on Linux/macOS against the real
windows-sys 0.59 crate, whose link! macros expand to signature-identical
extern stubs on non-Windows hosts. This catches exactly the class of bugs
the external code review found (GETLASTINPUTINFO vs LASTINPUTINFO, HWND
integer casts, wrap-bug API misuse) without a Windows toolchain.

Usage:
    python3 tools/gen-win-sig.py [--repo REPO_ROOT] [--out GEN_DIR]

Defaults resolve relative to this script's location, so it works from any
checkout. Re-run whenever a covered source changes, then:
    cd tools/win-sig-check && cargo check
"""
import argparse
from pathlib import Path

# Repo root = two levels above this script (tools/gen-win-sig.py).
DEFAULT_REPO = Path(__file__).resolve().parent.parent
SOURCES_REL = {
    "crates/timekeeper-engine/src/clocks.rs": "clocks.rs",
    "apps/timekeeper-shell/src/idle.rs": "idle.rs",
    "apps/timekeeper-shell/src/session.rs": "session.rs",
    "apps/timekeeper-shell/src/platform.rs": "platform.rs",
}

# Every cfg predicate that mentions the bare token `windows` gets it
# widened to the wincheck feature. cfgs about other targets are untouched.
WIDEN = [
    ("#[cfg(windows)]", '#[cfg(any(windows, feature = "wincheck"))]'),
    ("#[cfg(not(windows))]", '#[cfg(not(any(windows, feature = "wincheck")))]'),
    (
        "#[cfg(not(any(unix, windows)))]",
        '#[cfg(not(any(unix, any(windows, feature = "wincheck"))))]',
    ),
    (
        '#[cfg(not(any(windows, target_os = "macos")))]',
        '#[cfg(not(any(any(windows, feature = "wincheck"), target_os = "macos")))]',
    ),
    (
        '#[cfg(not(any(target_os = "linux", target_os = "macos", windows)))]',
        '#[cfg(not(any(target_os = "linux", target_os = "macos", '
        'any(windows, feature = "wincheck"))))]',
    ),
]


def transform(text: str, src: Path) -> str:
    for old, new in WIDEN:
        text = text.replace(old, new)
    if src.name == "platform.rs":
        # The mock window type replaces tauri::WebviewWindow (same method
        # shapes as the real #[cfg(windows)] API).
        text = text.replace(
            "use tauri::WebviewWindow;",
            "use crate::mock_win::WebviewWindow;",
        )
    if src.name == "idle.rs":
        # observed_idle() is a chain of cfg-gated blocks; keep only the
        # Windows one. The X11 path is compiled (and already verified) by
        # the real shell cargo check on a Linux host.
        text = text.replace(
            '#[cfg(all(unix, not(target_os = "macos")))]',
            '#[cfg(any())] /* x11 idle: covered by the real host build */',
        )
    if src.name == "clocks.rs":
        # Keep ONLY the Windows `mod imp` compiled: on Linux the native imp
        # would also compile and collide (duplicate `mod imp` + duplicate
        # `impl Clocks for RealClocks`). The Linux implementation is already
        # fully checked by the real workspace build on this host. `cfg(any())`
        # is never true.
        text = text.replace(
            '#[cfg(target_os = "linux")]',
            '#[cfg(any())] /* linux imp: covered by the real host build */',
        )
    return text


def main() -> None:
    ap = argparse.ArgumentParser()
    ap.add_argument("--repo", type=Path, default=DEFAULT_REPO)
    ap.add_argument(
        "--out",
        type=Path,
        default=DEFAULT_REPO / "tools/win-sig-check/src/gen",
    )
    args = ap.parse_args()

    if not (args.repo / "Cargo.toml").exists():
        ap.error(f"{args.repo} does not look like the repo root")

    args.out.mkdir(parents=True, exist_ok=True)
    for rel, name in SOURCES_REL.items():
        src = args.repo / rel
        text = src.read_text(encoding="utf-8")
        (args.out / name).write_text(transform(text, src), encoding="utf-8")
        print(f"generated {args.out / name}")


if __name__ == "__main__":
    main()
