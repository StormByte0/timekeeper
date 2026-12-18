#!/usr/bin/env bash
# Timekeeper developer loop: format, lint, test, build.
# Source scripts/setup-env.sh (or have cargo on PATH) before running.
set -euo pipefail
cd "$(dirname "${BASH_SOURCE[0]}")/.."

echo "==> fmt"
cargo fmt --all

echo "==> clippy"
cargo clippy --all-targets -- -D warnings

echo "==> test"
cargo test

echo "==> build (debug)"
cargo build

echo
echo "Engine + CLI green. Shell must be built from apps/timekeeper-shell."
