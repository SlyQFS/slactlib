**English** | [Русский](https://github.com/SlyQFS/slactlib/blob/main/README.ru.md)

<p align="center">
  <img src="https://raw.githubusercontent.com/SlyQFS/slactlib/main/docs/logo.png" width="720" alt="slactlib">
</p>

<p align="center"><strong>Automatic LACT profile switching on Linux</strong></p>

<p align="center">
  <a href="https://github.com/SlyQFS/slactlib/releases/latest"><img src="https://img.shields.io/github/v/release/SlyQFS/slactlib?style=flat&label=release" alt="Latest release"></a>
  <img src="https://img.shields.io/badge/Linux-x86_64-1793d1?style=flat&logo=linux&logoColor=white" alt="Linux: x86_64">
  <img src="https://img.shields.io/badge/Rust-Cargo-dea584?style=flat&logo=rust&logoColor=white" alt="Rust: Cargo">
  <img src="https://img.shields.io/badge/KDE-Plasma-1d99f3?style=flat&logo=kde&logoColor=white" alt="KDE: Plasma">
</p>

**slactlib** automatically switches [LACT](https://github.com/ilya-zlobintsev/LACT) profiles when games or work applications start.

## Features

- Automatic game detection (Steam, Wine/Proton) and manual application selection.
- Three modes: GAME, WORK and DESKTOP. No direct writes to GPU settings.
- Simple TUI for configuring LACT profiles, diagnostics and saving settings.
- Lightweight background watcher: monitors process events instead of scanning continuously.

## Screenshots

<p align="center">
  <img src="https://raw.githubusercontent.com/SlyQFS/slactlib/main/docs/screenshots/home.png" width="760" alt="slactlib main menu">
  <br><sub>Main menu</sub>
</p>

<p align="center">
  <img src="https://raw.githubusercontent.com/SlyQFS/slactlib/main/docs/screenshots/processes.png" width="760" alt="Process selection and game detection">
  <br><sub>Processes and games</sub>
</p>

## Installation

Unsurprisingly, slactlib requires [LACT](https://github.com/ilya-zlobintsev/LACT). Download the package for your distribution version (x86_64) from [Releases](https://github.com/SlyQFS/slactlib/releases/latest).

**Arch Linux:**

```bash
sudo pacman -U ./slactlib-*-x86_64.pkg.tar.zst
```

**Debian 13 / Ubuntu 24.04, 26.04:**

```bash
sudo apt install ./slactlib_*_amd64.deb
```

**Fedora 43 / 44:**

```bash
sudo dnf install ./slactlib-*.fc*.x86_64.rpm
```

**openSUSE Tumbleweed:**

```bash
sudo zypper install ./slactlib-*.opensuse-tumbleweed.x86_64.rpm
```

## Build from source

```bash
git clone https://github.com/SlyQFS/slactlib.git
cd slactlib
cargo build --locked --release
./target/release/slactlib --demo
```

## Usage

Run `slactlib setup`, select your LACT profiles, then choose **Save settings** and **Yes**.

Enable autostart after setup:

```bash
systemctl --user enable --now slactlib.service
```

| Command | Action |
| --- | --- |
| `slactlib setup` | Configure profiles |
| `slactlib doctor` | Connection diagnostics |
| `slactlib --demo` | Demo without changing LACT |
| `slactlib-watch --dry-run --configured --seconds 20` | Check profile selection without making changes |

## Uninstall

Stop the service:

```bash
systemctl --user disable --now slactlib.service
```

If you used Exclusive GAME, restore the native rule by following the [guide](https://github.com/SlyQFS/slactlib/blob/main/docs/usage.md#exclusive-game). Then remove slactlib with your package manager.

## License

[GPL 3.0](LICENSE)

The banner artwork features Aira from OFF SCRIPT (© OFFscrambledEGG) and is not covered by the GPL license.
