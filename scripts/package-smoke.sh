#!/usr/bin/env bash
set -euo pipefail
cd "$(dirname "$0")/.."
root=$PWD
pkg=${1:?Usage: package-smoke.sh dist/package.pkg.tar.zst}
pkg=$(realpath "$pkg")
stage=$(mktemp -d "$root/target/arch-root.XXXXXX")
trap 'python3 -c "import shutil,sys; shutil.rmtree(sys.argv[1])" "$stage"' EXIT
bsdtar -xf "$pkg" -C "$stage"
mkdir -p "$stage"/{proc,dev,tmp}
ln -s usr/lib "$stage/lib"
ln -s usr/lib "$stage/lib64"
test -x "$stage/usr/bin/slactlib"
test -x "$stage/usr/bin/slactlib-watch"
test -f "$stage/usr/lib/systemd/user/slactlib.service"
test -f "$stage/usr/share/doc/slactlib/AI_GUIDE.md"
for doc in packaging.md usage.md usage.ru.md screenshots/save.png screenshots/game-review.png; do
  test -f "$stage/usr/share/doc/slactlib/docs/$doc"
done
bwrap --die-with-parent --unshare-pid --unshare-net \
  --ro-bind "$stage" / --ro-bind /usr/lib /usr/lib \
  --proc /proc --dev /dev --tmpfs /tmp --setenv HOME /tmp \
  --setenv XDG_CONFIG_HOME /tmp/config -- /usr/bin/slactlib --demo
bwrap --die-with-parent --unshare-pid --unshare-net \
  --ro-bind "$stage" / --ro-bind /usr/lib /usr/lib \
  --proc /proc --dev /dev --tmpfs /tmp --setenv HOME /tmp \
  --setenv XDG_CONFIG_HOME /tmp/config -- /usr/bin/slactlib-watch --dry-run --seconds 0
