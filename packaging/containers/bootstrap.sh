#!/usr/bin/env bash
set -euo pipefail
family=${1:?family: deb, fedora, suse}
purpose=${2:?purpose: build or test}
case "$family" in
  deb)
    export DEBIAN_FRONTEND=noninteractive
    if [[ $purpose == test ]]; then
      # Some official minimal images exclude /usr/share/doc by default.
      # Include only this package's documentation in the test container.
      cat > /etc/dpkg/dpkg.cfg.d/zz-slactlib-test <<'EOF'
path-include=/usr/share/doc/slactlib
path-include=/usr/share/doc/slactlib/*
path-include=/usr/share/doc/slactlib/docs/*
path-include=/usr/share/doc/slactlib/docs/screenshots/*
EOF
    fi
    apt-get update
    if [[ $purpose == build ]]; then
      apt-get install -y --no-install-recommends ca-certificates curl gcc libc6-dev make pkg-config xz-utils dpkg-dev binutils
    else
      apt-get install -y --no-install-recommends python3 binutils libgcc-s1
    fi
    ;;
  fedora)
    if [[ $purpose == build ]]; then
      dnf -y install gcc glibc-devel make curl-minimal ca-certificates xz tar gzip rpm-build binutils
    else
      dnf -y install python3 binutils libgcc
    fi
    ;;
  suse)
    zypper --non-interactive refresh
    if [[ $purpose == build ]]; then
      zypper --non-interactive install --no-recommends gcc glibc-devel make curl ca-certificates xz tar gzip rpm-build binutils
    else
      zypper --non-interactive install --no-recommends python3 binutils libgcc_s1
    fi
    ;;
  *) exit 2 ;;
esac
if [[ $purpose == build ]]; then
  export RUSTUP_HOME=${RUSTUP_HOME:-/opt/rustup} CARGO_HOME=${CARGO_HOME:-/opt/cargo}
  export RUSTUP_NO_UPDATE_CHECK=1
  if [[ -x $CARGO_HOME/bin/rustup ]] && "$CARGO_HOME/bin/rustup" run 1.90.0 rustc --version; then
    exit 0
  fi
  url=https://static.rust-lang.org/rustup/dist/x86_64-unknown-linux-gnu/rustup-init
  curl -fsSL --retry 5 "$url" -o /tmp/rustup-init
  curl -fsSL --retry 5 "$url.sha256" -o /tmp/rustup-init.sha256
  printf '%s  %s\n' "$(cut -d ' ' -f 1 /tmp/rustup-init.sha256)" /tmp/rustup-init | sha256sum -c -
  chmod 755 /tmp/rustup-init
  /tmp/rustup-init -y --no-modify-path --profile minimal --default-toolchain 1.90.0
fi
