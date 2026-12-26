#!/usr/bin/env bash
set -euo pipefail
cd "$(dirname "$0")/.."
cargo fmt --all -- --check
cargo clippy --locked --all-targets -- -D warnings
cargo clippy --locked --no-default-features --bin slactlib-watch -- -D warnings
cargo test --locked
cargo build --locked --release
cargo build --locked --release --no-default-features --bin slactlib-watch
for bin in slactlib slactlib-watch; do
  size=$(stat -c %s "${CARGO_TARGET_DIR:-target}/release/$bin")
  echo "$bin: $size bytes"
  (( size <= 64000000 ))
done
