#!/usr/bin/env bash
set -euo pipefail
family=${1:?family}
src=/work/slactlib-0.2.1
bash "$src/packaging/containers/bootstrap.sh" "$family" build
export RUSTUP_HOME=${RUSTUP_HOME:-/opt/rustup} CARGO_HOME=${CARGO_HOME:-/opt/cargo}
export PATH=$CARGO_HOME/bin:$PATH RUSTUP_TOOLCHAIN=1.90.0
export CARGO_BUILD_JOBS=2 CARGO_NET_RETRY=5 CARGO_HTTP_MULTIPLEXING=false
rustc --version
cargo --version
mkdir -p /out
if [[ $family == deb ]]; then
  cd "$src"
  cargo build --locked --release --jobs 2
  cargo build --locked --release --no-default-features --bin slactlib-watch --jobs 2
  cargo test --locked --jobs 2
  root=/work/debroot
  mkdir -p "$root/DEBIAN" /work/shlibs/debian
  bash packaging/containers/install.sh "$src" "$root"
  cat > /work/shlibs/debian/control <<'EOF'
Source: slactlib
Section: utils
Priority: optional
Maintainer: Local build <local@localhost>
Standards-Version: 4.7.0

Package: slactlib
Architecture: amd64
Description: Local LACT profile wizard and process watcher
EOF
  cd /work/shlibs
  deps=$(dpkg-shlibdeps -O -e"$src/target/release/slactlib" -e"$src/target/release/slactlib-watch" | sed -n 's/^shlibs:Depends=//p')
  [[ -n $deps ]]
  cat > "$root/DEBIAN/control" <<EOF
Package: slactlib
Version: 0.2.1-1
Architecture: amd64
Maintainer: Local build <local@localhost>
Section: utils
Priority: optional
Depends: $deps
Description: Local LACT profile wizard and process watcher
EOF
  dpkg-deb --build --root-owner-group "$root" /out/slactlib_0.2.1-1_amd64.deb
else
  rpmbuild -bb --define '_topdir /work/rpmbuild' --define '_sourcedir /work' \
    "$src/packaging/containers/slactlib.spec"
  find /work/rpmbuild/RPMS -type f -name '*.rpm' -exec cp '{}' /out/ ';'
fi
ls -lh /out
