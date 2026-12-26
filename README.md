# slactlib — Automatic LACT profiles on Linux

**A lightweight watcher for switching GPU profiles when games or work apps start.**

![Linux](https://img.shields.io/badge/platform-Linux-1793d1) ![Rust](https://img.shields.io/badge/built%20with-Rust-dea584) ![Version](https://img.shields.io/badge/version-0.2.1-5865f2)

[English](README.md) · [Русский](README.ru.md)

Keep your existing [LACT](https://github.com/ilya-zlobintsev/LACT) profiles and let slactlib select the right one based on running processes. The watcher is event-driven, and the TUI is only needed to configure it. KDE Plasma is the primary target; GNOME and Hyprland have not been verified.

<p align="center"><img src="docs/screenshots/home.png" alt="slactlib demo: game detection, profile mappings and configured targets" width="760"></p>

## Features

- **Automatic game detection:** Steam, Wine and launcher-aware heuristics distinguish games from background tools such as Proton's Xalia. Select an executable manually when needed.
- **Three profile modes:** GAME takes priority over optional WORK; DESKTOP can follow LACT's native rules.
- **Low overhead:** the process connector and pidfds avoid constant full process polling. A periodic reconciliation and a fallback scanner handle missed events.
- **Simple TUI:** configure detection, profile mappings and diagnostics; save with a single Yes/No confirmation after seeing the affected profiles.
- **Safe integration:** never writes GPU tuning values. Own holds are released when no longer needed; optional Exclusive GAME changes a native rule only with explicit confirmation.
- **Local snapshots:** compare before/after saved settings and restore local rule drafts without restoring GPU values.

## Installation

**Requirements:** Linux, LACT for live integration, and Rust/Cargo for source builds. The packaged binaries require glibc and libgcc. Packages are built separately for Arch, Debian 13, Ubuntu 24.04/26.04, Fedora 43/44 and openSUSE Tumbleweed x86_64. See [packaging instructions](docs/packaging.md).

```sh
git clone https://github.com/SlyQFS/slactlib.git
cd slactlib
cargo build --locked --release
./target/release/slactlib --demo
```

The demo is isolated: no LACT connection or configuration writes. For live setup, stop any existing watcher, run `./target/release/slactlib doctor` and then `./target/release/slactlib setup`. Choose **Save settings**, review the affected profiles, and confirm **Yes** before starting the watcher.

Once installed via a supported package, enable the user service explicitly:

```sh
systemctl --user enable --now slactlib.service
```

**Uninstall:** stop the watcher and restore the native GAME rule if Exclusive is enabled, then remove the package using your distribution's package manager. See the [safe restoration steps](docs/usage.md#exclusive-game) before downgrading or uninstalling. Package installation does not enable the service automatically.

## How it works

1. Select exact LACT profiles for GAME, DESKTOP and optional WORK. **Follow LACT** leaves idle switching to LACT.
2. The watcher observes the current UID through the Linux process connector, tracks relevant exits using pidfds and reconciles `/proc` periodically. If these facilities are unavailable, it falls back to a five-second scan.
3. Matching games outrank work apps. Steam/Wine games must show rendering evidence unless manually selected; launcher and Proton support processes are ignored. GAME exit has a configurable delay (two seconds by default).
4. An approved profile is held through LACT IPC. Only the watcher's own hold is released. The wizard does not modify GPU tuning; LACT's own switching may reset active settings or run hooks, so review before applying.

| Mode | Trigger |
| --- | --- |
| GAME | Selected or detected game is running |
| WORK | Enabled work app is running, with no game |
| DESKTOP | Neither mode matches; fixed profile or Follow LACT |

<p align="center"><img src="docs/screenshots/processes.png" alt="Demo game detection" width="760"><br><img src="docs/screenshots/save.png" alt="Save settings with explicit Yes or No confirmation" width="760"></p>

## Usage and safety

- [Full usage guide](docs/usage.md): keyboard shortcuts, mappings, dry-run, service, Exclusive GAME, profile approval, snapshots and upgrades.
- [AI and manual troubleshooting guide](AI_GUIDE.md): review rules, limits and recovery.
- [Packaging](docs/packaging.md): supported build targets and ABI limitations.

Check the intended profile without changing LACT:

```sh
slactlib-watch --dry-run --configured --seconds 20
```

## Checks

```sh
./scripts/check.sh     # Formatting, Clippy, tests and release builds
./scripts/smoke.sh     # Demo and watcher dry run
./scripts/wine-smoke.sh # Optional isolated Wine check (Wine + bubblewrap)
```

`python3 scripts/gaming-smoke.py --bin target/release/slactlib --watch-bin target/release/slactlib-watch` runs an isolated fake-IPC and real terminal test. `python3 scripts/capture-tui.py` regenerates the demo screenshots from actual Ratatui frames (Python Pillow and fontconfig required). No real GPU profile writes are performed by these checks.

## Project structure

```text
src/                 Rust watcher, LACT IPC, configuration and TUI
src/bin/watch.rs     Standalone watcher entry point (no TUI dependencies)
src/tui/             Terminal rendering and setup backend
tests/               Process, profile and IPC regression tests
scripts/             Checks, isolated smoke tests and packaging tools
packaging/           Distribution recipes and user service
docs/                Usage guides, logo and rendered demo screenshots
```

## License

No project license has been declared yet.
