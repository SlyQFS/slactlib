#!/usr/bin/env bash
set -euo pipefail
cd "$(dirname "$0")/.."
version=$(awk -F '"' '/^version = / {print $2; exit}' Cargo.toml)
out=${OUT_DIR:-"dist/$version"}
mkdir -p "$out"
# The Arch recipe is distributed separately: its checksum refers to this archive.
tar --sort=name --mtime=@0 --owner=0 --group=0 --numeric-owner \
  --exclude='*/__pycache__' --exclude='*.pyc' \
  --transform="s,^,slactlib-$version/," -cf - \
  Cargo.toml Cargo.lock src tests examples scripts packaging/slactlib.service packaging/containers \
  README.md README.ru.md LICENSE NOTICE AI_GUIDE.md AGENTS.md docs | gzip -n > "$out/slactlib-$version.tar.gz"
sha256sum "$out/slactlib-$version.tar.gz"
