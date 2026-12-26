#!/usr/bin/env bash
set -euo pipefail
cd "$(dirname "$0")/.."
if command -v busctl >/dev/null && names=$(busctl --user --no-pager list 2>/dev/null); then
  for name in org.kde.KWin org.kde.plasmashell; do
    if awk -v n="$name" '$1==n {found=1} END {exit !found}' <<< "$names"; then echo "$name: доступен"; else echo "$name: не найден"; fi
  done
else
  echo 'Пользовательская D-Bus недоступна'
fi
cargo run --locked --bin slactlib -- --demo </dev/null
cargo run --locked --no-default-features --bin slactlib-watch -- --dry-run --seconds 1
