#!/usr/bin/env bash
set -euo pipefail
family=${1:?family}
pkg=${2:?package path}
export HOME=/tmp/slactlib-user XDG_CONFIG_HOME=/tmp/slactlib-user/config
export XDG_STATE_HOME=/tmp/slactlib-user/state XDG_RUNTIME_DIR=/tmp/slactlib-user/run
mkdir -p "$HOME" "$XDG_RUNTIME_DIR"
chmod 700 "$XDG_RUNTIME_DIR"
test ! -S /run/lactd.sock
test ! -S "$XDG_RUNTIME_DIR/lactd.sock"
if [[ $family == deb ]]; then
  dpkg --info "$pkg"
  dpkg -i "$pkg"
  dpkg-query -W -f='Version: ${Version}\nDepends: ${Depends}\n' slactlib
  dpkg -L slactlib > /tmp/files
else
  rpm -qp --qf 'Version: %{VERSION}-%{RELEASE}\n' "$pkg"
  rpm -qp --requires "$pkg"
  rpm --checksig "$pkg"
  rpm -Uvh "$pkg"
  rpm -ql slactlib > /tmp/files
fi
for f in /usr/bin/slactlib /usr/bin/slactlib-watch \
  /usr/lib/systemd/user/slactlib.service /usr/share/doc/slactlib/AI_GUIDE.md \
  /usr/share/doc/slactlib/README.md /usr/share/doc/slactlib/README.ru.md /usr/share/doc/slactlib/LICENSE /usr/share/doc/slactlib/NOTICE \
  /usr/share/doc/slactlib/docs/logo.png /usr/share/doc/slactlib/docs/usage.md \
  /usr/share/doc/slactlib/docs/usage.ru.md; do
  test -f "$f"
done
for screen in home processes work save mappings targets doctor game-review; do
  test -f "/usr/share/doc/slactlib/docs/screenshots/$screen.png"
done
grep -q '^ExecStart=/usr/bin/slactlib-watch$' /usr/lib/systemd/user/slactlib.service
grep -q '^WantedBy=default.target$' /usr/lib/systemd/user/slactlib.service
if grep -E '\.(wants|requires)/' /tmp/files; then
  echo 'Unexpected enabled unit in package' >&2
  exit 1
fi
for bin in /usr/bin/slactlib /usr/bin/slactlib-watch; do
  size=$(stat -c %s "$bin")
  echo "$bin: $size bytes"
  (( size <= 64000000 ))
done
/usr/bin/slactlib --help
/usr/bin/slactlib gaming --help
/usr/bin/slactlib-watch --help
(
  cli_root=$(mktemp -d)
  trap 'rm -rf "$cli_root"' EXIT
  export XDG_CONFIG_HOME="$cli_root/config" XDG_STATE_HOME="$cli_root/state"
  test "$(/usr/bin/slactlib delay)" = 'GAME exit delay: 2 s'
  test ! -e "$XDG_CONFIG_HOME"
  /usr/bin/slactlib delay 0
  test "$(/usr/bin/slactlib delay)" = 'GAME exit delay: 0 s'
  /usr/bin/slactlib delay 10
  test "$(/usr/bin/slactlib delay)" = 'GAME exit delay: 10 s'
  if /usr/bin/slactlib delay 11; then exit 1; fi
)
python3 /work/pty_smoke.py
/usr/bin/slactlib-watch --dry-run --seconds 1 --fallback
/usr/bin/slactlib-watch --dry-run --seconds 1
test ! -e "$XDG_CONFIG_HOME"
test ! -e "$XDG_STATE_HOME"
# Seed the real XDG paths before reinstalling; compare exact bytes afterward.
config="$XDG_CONFIG_HOME/lact-profile-wizard/config.json"
backup="$XDG_STATE_HOME/slactlib/backups/retention-sentinel"
mkdir -p "$(dirname "$config")" "$(dirname "$backup")"
printf '%s\n' '{"games":[],"work":[],"work_enabled":false,"steam":true,"fingerprints":{}}' > /tmp/expected-config
printf 'retained backup data\n' > /tmp/expected-backup
cp /tmp/expected-config "$config"
cp /tmp/expected-backup "$backup"
verify_retained() {
  python3 - "$config" "$backup" <<'PY'
from pathlib import Path
import sys
assert Path(sys.argv[1]).read_bytes() == Path("/tmp/expected-config").read_bytes()
assert Path(sys.argv[2]).read_bytes() == Path("/tmp/expected-backup").read_bytes()
PY
}
if [[ $family == deb ]]; then
  dpkg -i "$pkg"
else
  rpm -Uvh --replacepkgs "$pkg"
fi
verify_retained
echo 'Reinstall retained config and backups: passed'
if [[ $family == deb ]]; then
  dpkg --remove slactlib
else
  rpm -e slactlib
fi
verify_retained
test ! -e /usr/bin/slactlib
echo 'Install, reinstall, removal, retained data, disabled unit, no LACT: passed'
