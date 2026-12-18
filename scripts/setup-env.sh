#!/usr/bin/env bash
# Timekeeper development environment setup.
#
# Installs a project-local Rust toolchain (nothing is written to ~) and
# prints the build commands. Idempotent: re-running is safe.
set -euo pipefail

ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
TOOLCHAIN="$ROOT/.toolchain"

if [ ! -x "$TOOLCHAIN/cargo/bin/cargo" ]; then
  mkdir -p "$TOOLCHAIN"
  echo "==> Downloading rustup-init…"
  ARCH="$(uname -m)-$(uname -s | tr '[:upper:]' '[:lower:]' | sed 's/darwin/apple-darwin/;s/linux/-unknown-linux-gnu/')"
  # Normalise the tuple for the platforms we care about.
  case "$(uname -s)-$(uname -m)" in
    Linux-x86_64)  TARGET="x86_64-unknown-linux-gnu" ;;
    Linux-aarch64) TARGET="aarch64-unknown-linux-gnu" ;;
    Darwin-x86_64) TARGET="x86_64-apple-darwin" ;;
    Darwin-arm64)  TARGET="aarch64-apple-darwin" ;;
    *) echo "unsupported platform: $(uname -s) $(uname -m)"; exit 1 ;;
  esac
  curl -fsSL -o "$TOOLCHAIN/rustup-init" \
    "https://static.rust-lang.org/rustup/dist/$TARGET/rustup-init"
  chmod +x "$TOOLCHAIN/rustup-init"

  echo "==> Installing toolchain into $TOOLCHAIN …"
  RUSTUP_HOME="$TOOLCHAIN/rustup" CARGO_HOME="$TOOLCHAIN/cargo" \
    "$TOOLCHAIN/rustup-init" -y --default-toolchain 1.100.1 --profile default \
    --no-modify-path
fi

cat <<ENV

  Timekeeper environment ready. Source it with:

      source $TOOLCHAIN/env.sh

  Then:

      cargo build && cargo test        # engine + cli (82 tests)
      cargo clippy --all-targets
      cargo fmt

  Desktop shell (needs platform GUI libs — see apps/timekeeper-shell/README.md):

      cd apps/timekeeper-shell && cargo run

ENV
