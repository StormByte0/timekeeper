# Environment

Toolchain + environment notes for working on this repository.

## Rust toolchain

Pinned in [`rust-toolchain.toml`](../rust-toolchain.toml):

* channel `1.100.1` (rustc 1.100.1, 2026-11-25 build)
* components: `rustfmt`, `clippy`
* MSRV: the code uses no bleeding-edge features; any stable ≥ 1.85 should
  compile it (pin your own toolchain if needed; CI should use the pin).

`scripts/setup-env.sh` installs the toolchain non-interactively into a
project-local toolchain directory (no writes to `~`), mirroring how this
implementation's environment was set up:

```sh
source scripts/setup-env.sh   # installs to ./.toolchain if not present
cargo test -p timekeeper-engine
```

## Layout of environment bits

```
.toolchain/          # rustup + cargo homes (NOT committed; .gitignore covers it)
  ├── env.sh         # source this to get cargo/rustc on PATH
  ├── rustup/
  ├── cargo/
  └── rustup-init     # the downloaded bootstrap binary
```

The engine and CLI need **no system libraries beyond a C compiler**
(`cc`/`gcc`/clang — `rusqlite` bundles its own SQLite). Verified in a fresh
Debian container with `gcc 14` and 4 GB RAM.

## Shell (desktop) prerequisites

The Tauri v2 shell has platform prerequisites (this is the part that could
NOT be verified in the engine-only sandbox):

* **Linux (X11/XWayland)**: `libwebkit2gtk-4.1-dev`, `build-essential`,
  `libssl-dev`, `libgtk-3-dev`, `libayatana-appindicator3-dev` (tray),
  `librsvg2-dev`.
* **Windows**: WebView2 runtime (auto-installed by the bootstrapper),
  MSVC toolchain.
* **macOS**: Xcode CLT, macOS 12+.

## Engine-only verification (what was actually run here)

```text
$ cargo build -p timekeeper-engine -p timekeeper-cli   # ok
$ cargo test -p timekeeper-engine                      # 82 passed, 0 failed
$ cargo clippy -p timekeeper-engine --all-targets      # 0 warnings
$ cargo fmt --check                                    # clean
$ printf '{WAKE…}' | timekeeper-cli --db … run         # smoke: ok
```

## v0.1.1 round: shell checks in the same environment

The shell crate is **type-checked** here too, plus a Windows signature
harness. Neither needs a display server or a Windows SDK:

```text
$ # shell type-check (GTK/webkit system libs missing in this container —
$ # pkg-config METADATA stubs suffice because `cargo check` never links):
$ cd apps/timekeeper-shell
$ PKG_CONFIG_PATH=<stub-pc> PKG_CONFIG_LIBDIR=<stub-pc> cargo check   # ok

$ # Windows signature harness (shipped in-repo): regenerates src/gen/
$ # copies of the covered sources with their cfg(windows) gates widened,
$ # then compiles them against the real windows-sys 0.59 (whose link!
$ # macros expand to signature-identical extern declarations on Linux):
$ python3 tools/gen-win-sig.py
$ (cd tools/win-sig-check && cargo check)                     # ok
```

The harness is a standalone scratch crate (own lockfile, detached from the
workspace). What it proves: struct/field/constant names, pointer types and
function signatures for every `cfg(windows)` call site — the class of bugs
found in the external review (`GETLASTINPUTINFO`, isize HWND casts,
wrap-bug APIs). What it cannot prove: linking (nothing links under check)
and runtime behavior — those stay on the O1 spike's Windows checklist.

Machine profile used: 2 vCPU, 4 GB RAM, Debian (gcc 14.2.0-19),
rustc 1.100.1. The bundled-SQLite build of `rusqlite` is the slowest
dependency to cold-compile (~1–2 min on this class of machine).

## Regenerating assets

```sh
python3 scripts/gen_icons.py     # app icon + 5 tray states (needs Pillow)
```
