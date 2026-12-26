# Packaging and compatibility

slactlib provides an Arch x86_64 recipe and native container builds for the
targets below. Packages are built separately on each distribution. The user
unit is installed as a file only; it is not enabled or started.

| Target | LACT upstream distribution | slactlib package |
| --- | --- | --- |
| Debian 13 | Debian 13 DEB | Native DEB |
| Ubuntu 24.04 and 26.04 | Upstream DEB | Native DEB per release |
| Fedora 43 and 44 | RPM or upstream COPR | Native RPM per release |
| openSUSE Tumbleweed | Tumbleweed RPM | Native RPM; Leap is not covered |

## Container builds

From the project root, with Docker running and network access:

```sh
python3 scripts/container-packages.py
# Or build one target:
python3 scripts/container-packages.py --target debian-13
```

The script pins official image digests, builds serially with 1.5 CPUs and 3 GiB
per container, and installs build dependencies only inside containers. Rust
1.90.0 is installed there from the official Rust distribution. The native
package manager verifies repository metadata and packages normally. No host
directories, GPU devices, LACT socket or session bus are mounted. Test
containers are disconnected from the network before lifecycle and app tests.
The script removes only containers it created; it leaves images in Docker.

Outputs are in `dist/0.2.1/<target>/` with per-target checksums.
`dist/0.2.1/test-report.md` and `dist/0.2.1/NATIVE-SHA256SUMS` summarize results.
The Arch archive and package are also in `dist/0.2.1/`; see
`ARCH-SHA256SUMS`. Previous releases remain in their original locations. Use
`--replace` only when intentionally replacing an existing target package.
The recipes live in `packaging/containers/`. DEB dependencies are derived by
`dpkg-shlibdeps`; RPM dependencies are generated from the ELF files by RPM.
The current source is licensed under GPL-3.0-only and future packages include the license. The originally published 0.2.1 packages predate this change.
These locally built packages are not signed for distribution.

## Arch release

Generate the source archive from the matching checkout using `scripts/source-archive.sh` alongside `packaging/arch/PKGBUILD` and
`.SRCINFO`. For the original published 0.2.1 archive, use the recipe from the v0.2.1 tag. The recipe pins the archive SHA256. The Arch recipes are distributed
separately to avoid a checksum referring to itself. Build as an unprivileged user
with `makepkg --check`; supply the locked Cargo dependencies before an offline
build. The watcher is also built without default features. Do not use `-i` or
enable the user unit during packaging checks.

The LACT entries describe upstream distribution options. Check configured
repositories with `apt-cache policy lact`,
`dnf -C info --available lact` or `zypper --no-refresh search -s lact`.
The LACT GUI needs GTK4 and libadwaita; headless packages lack the GUI.
Flatpak GUI still needs a host daemon and appropriate socket access. See
[LACT 0.10.2 install notes](https://github.com/ilya-zlobintsev/LACT/blob/v0.10.2/README.md#L56-L79),
[release assets](https://github.com/ilya-zlobintsev/LACT/releases/tag/v0.10.2),
[upstream dependencies](https://github.com/ilya-zlobintsev/LACT/blob/v0.10.2/pkg/recipes/lact/recipe.yml#L13-L27)
and [Flatpak notes](https://github.com/ilya-zlobintsev/LACT/blob/v0.10.2/flatpak/README.md#L3-L30).

## Dependencies and ABI

The local release binaries require `libc.so.6` and `libgcc_s.so.1`.
At the T005 inspection the highest required GLIBC symbol was 2.39 for
slactlib and 2.34 for slactlib-watch. Check a particular build with:

~~~sh
readelf -d target/release/slactlib
readelf --version-info target/release/slactlib
readelf --version-info target/release/slactlib-watch
getconf GNU_LIBC_VERSION
~~~

[Debian 12](https://packages.debian.org/bookworm/libc6) has glibc 2.36,
[Debian 13](https://packages.debian.org/trixie/libc6) 2.41,
[Ubuntu 22.04](https://packages.ubuntu.com/jammy/libc6) 2.35 and
[Ubuntu 24.04](https://packages.ubuntu.com/noble/amd64/libc6) 2.39.
The old Arch UI cannot run on the older two. A matching version does not prove
compatibility: check architecture, all versioned symbols and libgcc, then
test on the target. Container packages are built on their respective targets.

Expected runtime packages are libc6 and libgcc-s1 on Debian/Ubuntu,
glibc and libgcc on Fedora, and glibc and libgcc_s1 on openSUSE. Confirm
generated dependencies in each build. LACT is an optional external service;
the user unit is optional and must not be enabled by package installation.
Build with Rust/Cargo compatible with Cargo.lock and a C linker. Run
`cargo test --locked` in the package check phase. Use native build roots and
vendor or otherwise supply locked dependencies for offline builds.
