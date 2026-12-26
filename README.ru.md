[English](https://github.com/SlyQFS/slactlib/blob/main/README.md) | **Русский**

<p align="center">
  <img src="https://raw.githubusercontent.com/SlyQFS/slactlib/main/docs/logo.png" width="720" alt="slactlib">
</p>

<p align="center"><strong>Автоматическое переключение профилей LACT в Linux</strong></p>

<p align="center">
  <a href="https://github.com/SlyQFS/slactlib/releases/latest"><img src="https://img.shields.io/github/v/release/SlyQFS/slactlib?style=flat&label=release" alt="Последний релиз"></a>
  <img src="https://img.shields.io/badge/Linux-x86_64-1793d1?style=flat&logo=linux&logoColor=white" alt="Linux: x86_64">
  <img src="https://img.shields.io/badge/Rust-Cargo-dea584?style=flat&logo=rust&logoColor=white" alt="Rust: Cargo">
  <img src="https://img.shields.io/badge/KDE-Plasma-1d99f3?style=flat&logo=kde&logoColor=white" alt="KDE: Plasma">
</p>

**slactlib** автоматически переключает профили [LACT](https://github.com/ilya-zlobintsev/LACT) при запуске игр и рабочих приложений.

## Возможности

- Автоматическое распознавание игр (Steam, Wine/Proton), ручной выбор приложений.
- Три режима: GAME, WORK и DESKTOP. Без прямой записи параметров GPU.
- Простой TUI для настройки профилей LACT, диагностики и сохранения настроек.
- Лёгкий фоновый наблюдатель: отслеживание событий процессов вместо постоянного сканирования.

## Скриншоты

<p align="center">
  <img src="https://raw.githubusercontent.com/SlyQFS/slactlib/main/docs/screenshots/home.png" width="760" alt="Главное меню slactlib">
  <br><sub>Главное меню</sub>
</p>

<p align="center">
  <img src="https://raw.githubusercontent.com/SlyQFS/slactlib/main/docs/screenshots/processes.png" width="760" alt="Выбор процессов и обнаружение игр">
  <br><sub>Процессы и игры</sub>
</p>

## Установка

Для работы slactlib требуется (неудивительно) [LACT](https://github.com/ilya-zlobintsev/LACT). Скачайте пакет для своей версии системы (x86_64) из [релизов](https://github.com/SlyQFS/slactlib/releases/latest).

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

## Сборка из исходников

```bash
git clone https://github.com/SlyQFS/slactlib.git
cd slactlib
cargo build --locked --release
./target/release/slactlib --demo
```

## Применение

Запустите `slactlib setup`, выберите профили LACT, затем **Save settings** и **Yes**.

После настройки включите автозапуск:

```bash
systemctl --user enable --now slactlib.service
```

| Команда | Действие |
| --- | --- |
| `slactlib setup` | Настройка профилей |
| `slactlib doctor` | Диагностика подключения |
| `slactlib --demo` | Демо без изменения LACT |
| `slactlib-watch --dry-run --configured --seconds 20` | Проверка выбора профиля без изменений |

## Удаление

Остановите службу:

```bash
systemctl --user disable --now slactlib.service
```

Если использовался Exclusive GAME, восстановите штатное правило по [руководству](https://github.com/SlyQFS/slactlib/blob/main/docs/usage.ru.md#exclusive-game). Затем удалите slactlib через пакетный менеджер.

## Лицензия

[GPL 3.0](LICENSE)

На баннере изображена Aira из OFF SCRIPT (© OFFscrambledEGG). Иллюстрация не распространяется по лицензии GPL.
