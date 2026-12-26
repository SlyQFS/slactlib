#!/usr/bin/env bash
set -euo pipefail
cd "$(dirname "$0")/.."
root=$PWD
version=$(awk -F '"' '/^version = / {print $2; exit}' Cargo.toml)
out=${OUT_DIR:-"$root/dist/$version"}
mkdir -p "$out"
out=$(cd "$out" && pwd)
OUT_DIR="$out" ./scripts/source-archive.sh
stage=$(mktemp -d "$root/target/arch-build.XXXXXX")
trap 'python3 -c "import shutil,sys; shutil.rmtree(sys.argv[1])" "$stage"' EXIT
cp packaging/arch/PKGBUILD packaging/arch/.SRCINFO "$out/slactlib-$version.tar.gz" "$stage/"
(cd "$stage" && PKGDEST="$out" makepkg --cleanbuild --check --noconfirm)
(cd "$out" && sha256sum "slactlib-$version.tar.gz" "slactlib-$version-1-x86_64.pkg.tar.zst" > ARCH-SHA256SUMS)
