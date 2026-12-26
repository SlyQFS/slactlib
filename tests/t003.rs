use slactlib::{
    config::{self, Lock, Settings},
    observe::Inventory,
    policy::Mode,
};
use std::{
    fs,
    os::unix::fs::symlink,
    path::{Path, PathBuf},
    process::{Command, Stdio},
    sync::atomic::{AtomicUsize, Ordering},
};

static NEXT: AtomicUsize = AtomicUsize::new(0);

struct Fixture(PathBuf);
impl Fixture {
    fn new() -> Self {
        let p = std::env::temp_dir().join(format!(
            "slactlib-t003-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
        fs::create_dir(&p).unwrap();
        Self(p)
    }
    fn proc(
        &self,
        pid: u32,
        parent: u32,
        name: &str,
        exe: &Path,
        evidence: (&[u8], &[u8], &str, &[u8]),
    ) {
        let (cmd, env, scope, maps) = evidence;
        let p = self.0.join(pid.to_string());
        fs::create_dir(&p).unwrap();
        fs::write(
            p.join("stat"),
            format!("{pid} ({name}) S {parent} {} 42", vec!["0"; 17].join(" ")),
        )
        .unwrap();
        symlink(exe, p.join("exe")).unwrap();
        fs::write(p.join("cmdline"), cmd).unwrap();
        fs::write(p.join("environ"), env).unwrap();
        fs::write(p.join("cgroup"), scope).unwrap();
        fs::write(p.join("maps"), maps).unwrap();
    }
    fn exe(&self, name: &str) -> PathBuf {
        let p = self.0.join(name);
        fs::create_dir_all(p.parent().unwrap()).unwrap();
        fs::write(&p, b"fixture").unwrap();
        p
    }
}
impl Drop for Fixture {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

#[test]
fn demo_without_terminal_never_writes_config_or_needs_lact() {
    let f = Fixture::new();
    let dir = f.0.join("config");
    let binary = env!("CARGO_BIN_EXE_slactlib");
    let output = Command::new(binary)
        .arg("--demo")
        .env("XDG_CONFIG_HOME", &dir)
        .stdin(Stdio::null())
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert!(String::from_utf8_lossy(&output.stdout).contains("DEMO"));
    assert!(!dir.exists());
}

#[test]
fn legacy_settings_and_lock_remain_shared() {
    let f = Fixture::new();
    let dir = f.0.join("lact-profile-wizard");
    let lock = Lock::acquire(&dir).unwrap();
    let settings = Settings {
        games: vec!["old-game".into()],
        steam: true,
        ..Settings::default()
    };
    config::save(&dir, &settings).unwrap();
    assert_eq!(config::load(&dir).unwrap().games, ["old-game"]);
    assert!(Lock::acquire(&dir).is_err());
    assert!(dir.join("instance.lock").exists());
    drop(lock);
    assert!(Lock::acquire(&dir).is_ok());
    assert!(config::directory()
        .unwrap()
        .ends_with("lact-profile-wizard"));
}

#[test]
fn linux_launcher_children_and_ordinary_apps_respect_priority() {
    for launcher in ["lutris", "PortProton", "proton"] {
        let f = Fixture::new();
        let wine = f.exe("wine64");
        let launcher_exe = f.exe(launcher);
        let browser = f.exe("firefox");
        let ide = f.exe("code");
        f.proc(100, 1, launcher, &launcher_exe, (b"", b"", "", b""));
        f.proc(
            101,
            100,
            "wine64",
            &wine,
            (
                b"wine64\0C:\\Games\\Test\\game.exe\0",
                b"WINEPREFIX=/tmp/p\0",
                "",
                b"dxvk",
            ),
        );
        f.proc(102, 1, "firefox", &browser, (b"", b"", "", b"libvulkan.so"));
        f.proc(103, 1, "code", &ide, (b"", b"", "", b"libvulkan.so"));
        let settings = Settings {
            work: vec!["code".into()],
            work_enabled: true,
            steam: true,
            ..Settings::default()
        };
        let mut inv = Inventory::new(f.0.clone(), unsafe { libc::geteuid() });
        inv.reconcile().unwrap();
        assert_eq!(inv.mode(&settings, true), Mode::Game, "{launcher}");
        fs::remove_dir_all(f.0.join("101")).unwrap();
        inv.reconcile().unwrap();
        assert_eq!(inv.mode(&settings, true), Mode::Work, "{launcher}");
        fs::remove_dir_all(f.0.join("103")).unwrap();
        inv.reconcile().unwrap();
        assert_eq!(inv.mode(&settings, true), Mode::Desktop, "{launcher}");
    }
}

#[test]
fn steam_scope_and_id_detect_child_but_not_launcher() {
    let f = Fixture::new();
    let steam = f.exe("steam");
    let game = f.exe("steamapps/common/Test/game");
    f.proc(
        200,
        1,
        "steam",
        &steam,
        (
            b"",
            b"SteamAppId=123\0",
            "0::/app-steam-app123-200.scope",
            b"libvulkan.so",
        ),
    );
    f.proc(
        201,
        200,
        "game",
        &game,
        (
            b"",
            b"SteamAppId=123\0",
            "0::/app-steam-app123-201.scope",
            b"",
        ),
    );
    let settings = Settings {
        steam: true,
        ..Settings::default()
    };
    let mut inv = Inventory::new(f.0.clone(), unsafe { libc::geteuid() });
    inv.reconcile().unwrap();
    assert_eq!(inv.mode(&settings, true), Mode::Game);
    fs::remove_dir_all(f.0.join("201")).unwrap();
    inv.reconcile().unwrap();
    assert_eq!(inv.mode(&settings, true), Mode::Desktop);
}

#[test]
fn steam_wine_background_children_do_not_hold_game_after_exit() {
    let f = Fixture::new();
    let steam = f.exe("steam");
    let wine = f.exe("wine64");
    let scope = "0::/app-steam-app123-200.scope";
    let env = b"SteamAppId=123\0WINEPREFIX=/tmp/p\0";
    f.proc(200, 1, "steam", &steam, (b"", env, scope, b"libvulkan.so"));
    for (pid, cmd, maps) in [
        (
            201,
            b"wine64\0C:\\Program Files\\SilverPalaceLauncherGlobal\\Launcher.exe\0".as_slice(),
            b"libvulkan.so".as_slice(),
        ),
        (
            202,
            b"wine64\0C:\\Program Files\\SilverPalaceLauncherGlobal\\Update.exe\0".as_slice(),
            b"libvulkan.so".as_slice(),
        ),
        (
            203,
            b"wine64\0C:\\Games\\Test\\BackgroundTask.exe\0".as_slice(),
            b"".as_slice(),
        ),
        (
            205,
            b"wine64\0\\\\?\\Z:\\home\\u\\.local\\share\\Steam\\steamapps\\common\\Proton - Experimental\\files\\share\\wine/../xalia/xalia.exe\0".as_slice(),
            b"libvulkan.so".as_slice(),
        ),
        (
            206,
            b"wine64\0Z:\\home\\u\\Steam\\steamapps\\common\\Proton 11.0\\files\\bin\\runtime-tool.exe\0".as_slice(),
            b"libvulkan.so".as_slice(),
        ),
    ] {
        f.proc(pid, 200, "wine64", &wine, (cmd, env, scope, maps));
    }
    let settings = Settings {
        steam: true,
        ..Settings::default()
    };
    let mut inv = Inventory::new(f.0.clone(), unsafe { libc::geteuid() });
    inv.reconcile().unwrap();
    assert_eq!(inv.mode(&settings, true), Mode::Desktop);

    f.proc(
        204,
        200,
        "wine64",
        &wine,
        (
            b"wine64\0C:\\Games\\Test\\SilverPalaceClient-Win64-Shipping.exe\0",
            env,
            scope,
            b"",
        ),
    );
    inv.reconcile().unwrap();
    assert_eq!(inv.mode(&settings, true), Mode::Desktop);
    fs::write(f.0.join("204/maps"), b"vkd3d libvulkan.so").unwrap();
    inv.reconcile().unwrap();
    assert_eq!(inv.mode(&settings, true), Mode::Game);
    fs::remove_dir_all(f.0.join("204")).unwrap();
    inv.reconcile().unwrap();
    assert_eq!(inv.mode(&settings, true), Mode::Desktop);
    let manual = Settings {
        games: vec!["BackgroundTask.exe".into()],
        ..settings
    };
    assert_eq!(inv.mode(&manual, true), Mode::Game);
}
