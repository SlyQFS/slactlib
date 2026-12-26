#!/usr/bin/env bash
set -euo pipefail
src=${1:?source}
dest=${2:?package root}
install -Dm755 "$src/target/release/slactlib" "$dest/usr/bin/slactlib"
install -Dm755 "$src/target/release/slactlib-watch" "$dest/usr/bin/slactlib-watch"
install -Dm644 "$src/packaging/slactlib.service" "$dest/usr/lib/systemd/user/slactlib.service"
for doc in README.md README.ru.md LICENSE NOTICE AI_GUIDE.md; do
  install -Dm644 "$src/$doc" "$dest/usr/share/doc/slactlib/$doc"
done
for doc in packaging.md usage.md usage.ru.md; do
  install -Dm644 "$src/docs/$doc" "$dest/usr/share/doc/slactlib/docs/$doc"
done
install -Dm644 "$src/docs/logo.png" "$dest/usr/share/doc/slactlib/docs/logo.png"
for screen in home processes work save mappings targets doctor game-review; do
  install -Dm644 "$src/docs/screenshots/$screen.png" "$dest/usr/share/doc/slactlib/docs/screenshots/$screen.png"
done
