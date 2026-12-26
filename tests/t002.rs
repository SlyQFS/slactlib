use slactlib::{
    config::Settings,
    ipc::supports_empty,
    observe::{classify, decode, toggle_live, Cache, Event, Evidence, Identity},
    policy::Mode,
};
use std::collections::BTreeSet;

fn evidence(name: &str, path: &str) -> Evidence {
    Evidence {
        name: name.into(),
        path: path.into(),
        launcher: false,
        runtime: false,
        steam: false,
        graphics: false,
    }
}
fn id(start: u64, ino: u64) -> Identity {
    Identity {
        pid: 42,
        start,
        dev: 1,
        ino,
    }
}
#[test]
fn cache_invalidates_reuse_exec_and_missing() {
    let mut cache = Cache::default();
    cache.insert(id(1, 2), evidence("game", "/games/game"));
    assert!(cache.get(id(1, 2)).is_some());
    assert!(cache.get(id(2, 2)).is_none());
    assert!(cache.get(id(1, 3)).is_none());
    cache.exec(42);
    assert!(cache.get(id(1, 2)).is_none());
    cache.insert(id(2, 3), evidence("game", "/games/game"));
    cache.retain(&BTreeSet::new());
    assert!(cache.get(id(2, 3)).is_none());
}
#[test]
fn hybrid_needs_independent_evidence_and_respects_priority() {
    let settings = Settings {
        games: vec!["manual".into()],
        work: vec!["editor".into()],
        work_enabled: true,
        steam: true,
        ..Settings::default()
    };
    let mut wine = evidence("wine64", "/usr/bin/wine64");
    wine.runtime = true;
    wine.graphics = true;
    wine.launcher = true;
    assert_eq!(classify(&[wine], &settings), Mode::Desktop);
    let mut game = evidence("game.exe", "C:/Games/Game/game.exe");
    game.runtime = true;
    assert_eq!(classify(&[game.clone()], &settings), Mode::Desktop);
    game.graphics = true;
    assert_eq!(
        classify(&[evidence("editor", "/usr/bin/editor"), game], &settings),
        Mode::Game
    );
    assert_eq!(
        classify(&[evidence("editor", "/usr/bin/editor")], &settings),
        Mode::Work
    );
    let mut helper = evidence("crash_helper.exe", "C:/Games/Game/crash_helper.exe");
    helper.runtime = true;
    helper.graphics = true;
    assert_eq!(classify(&[helper], &settings), Mode::Desktop);
    assert_eq!(
        classify(&[evidence("manual", "/opt/manual")], &settings),
        Mode::Game
    );
}
fn packet(what: u32, pid: u32, tgid: u32) -> Vec<u8> {
    let mut b = vec![0u8; 76];
    b[0..4].copy_from_slice(&76u32.to_ne_bytes());
    b[16..20].copy_from_slice(&1u32.to_ne_bytes());
    b[20..24].copy_from_slice(&1u32.to_ne_bytes());
    b[32..34].copy_from_slice(&40u16.to_ne_bytes());
    b[36..40].copy_from_slice(&what.to_ne_bytes());
    b[52..56].copy_from_slice(&pid.to_ne_bytes());
    b[56..60].copy_from_slice(&tgid.to_ne_bytes());
    b
}
#[test]
fn connector_checks_packet_and_discards_thread_events() {
    assert_eq!(decode(&packet(2, 42, 42)), Ok(Some(Event::Exec(42))));
    assert_eq!(decode(&packet(2, 43, 42)), Ok(None));
    assert_eq!(decode(&packet(0, 0, 0)), Ok(Some(Event::Ack(0))));
    assert!(decode(&[0; 8]).is_err());
}
#[test]
fn stale_selection_is_removable_but_cannot_be_added() {
    let mut names = vec!["old".to_owned()];
    assert!(toggle_live(&mut names, "old", false));
    assert!(!toggle_live(&mut names, "old", false));
    assert!(toggle_live(&mut names, "live", true));
}
#[test]
fn empty_is_only_offered_for_known_lact_versions() {
    assert!(supports_empty("0.10.1"));
    assert!(supports_empty("0.10.2"));
    assert!(!supports_empty("unknown"));
}

#[test]
fn inventory_caches_environment_rechecks_maps_and_excludes_zombies() {
    use slactlib::observe::Inventory;
    use std::{
        fs,
        os::unix::fs::symlink,
        time::{Duration, Instant},
    };
    let root = std::env::temp_dir().join(format!("lact-t002-fixture-{}", std::process::id()));
    fs::create_dir(&root).unwrap();
    let proc = root.join("42");
    fs::create_dir(&proc).unwrap();
    let wine = root.join("wine64");
    fs::write(&wine, b"binary").unwrap();
    symlink(&wine, proc.join("exe")).unwrap();
    let stat = |state: &str, start: u64| {
        format!("42 (wine64) {state} {} {start}", vec!["0"; 18].join(" "))
    };
    fs::write(proc.join("stat"), stat("S", 10)).unwrap();
    fs::write(proc.join("cmdline"), b"wine64\0C:\\Games\\Test\\game.exe\0").unwrap();
    fs::write(proc.join("cgroup"), b"0::/user.slice/test.scope").unwrap();
    fs::write(proc.join("environ"), b"WINEPREFIX=/tmp/example\0").unwrap();
    fs::write(proc.join("maps"), b"").unwrap();
    let uid = unsafe { libc::geteuid() };
    let mut inventory = Inventory::new(root.clone(), uid);
    let settings = Settings {
        steam: true,
        ..Settings::default()
    };
    inventory.reconcile().unwrap();
    assert_eq!(inventory.mode(&settings, true), Mode::Desktop);
    inventory.reconcile().unwrap(); // candidate evidence refreshed on reconciliation
    fs::write(proc.join("maps"), b"/usr/lib/dxvk/d3d11.dll").unwrap();
    assert!(inventory.retry(Instant::now() + Duration::from_secs(3)));
    assert_eq!(inventory.mode(&settings, true), Mode::Game);
    fs::remove_file(proc.join("environ")).unwrap();
    fs::write(proc.join("stat"), stat("Z", 10)).unwrap();
    inventory.reconcile().unwrap();
    assert_eq!(inventory.mode(&settings, true), Mode::Desktop);
    fs::write(proc.join("stat"), stat("S", 11)).unwrap();
    assert!(inventory.exec(42).is_err()); // new identity needs its own environment
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn reconciliation_detects_graphics_after_deferred_checks() {
    use slactlib::observe::Inventory;
    use std::{
        fs,
        os::unix::fs::symlink,
        time::{Duration, Instant},
    };
    let root = std::env::temp_dir().join(format!("lact-t002-late-{}", std::process::id()));
    fs::create_dir(&root).unwrap();
    let p = root.join("42");
    fs::create_dir(&p).unwrap();
    let wine = root.join("wine64");
    fs::write(&wine, b"binary").unwrap();
    symlink(wine, p.join("exe")).unwrap();
    fs::write(
        p.join("stat"),
        format!("42 (wine64) S {} 10", vec!["0"; 18].join(" ")),
    )
    .unwrap();
    fs::write(p.join("cmdline"), b"wine64\0C:\\Games\\Test\\game.exe\0").unwrap();
    fs::write(p.join("cgroup"), b"0::/user.slice/test.scope").unwrap();
    fs::write(p.join("environ"), b"WINEPREFIX=/tmp/example\0").unwrap();
    fs::write(p.join("maps"), b"").unwrap();
    let mut inv = Inventory::new(root.clone(), unsafe { libc::geteuid() });
    let settings = Settings::default();
    inv.reconcile().unwrap();
    let later = Instant::now() + Duration::from_secs(10);
    for i in 0..3 {
        assert!(!inv.retry(later + Duration::from_secs(i * 3)));
    }
    assert!(inv.next_retry().is_none());
    fs::write(p.join("maps"), b"/usr/lib/dxvk/d3d11.dll").unwrap();
    inv.reconcile().unwrap();
    assert_eq!(inv.mode(&settings, true), Mode::Game);
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn fallback_rechecks_wine_arguments_after_missed_exec() {
    use slactlib::observe::Inventory;
    use std::{fs, os::unix::fs::symlink};
    let root = std::env::temp_dir().join(format!("lact-t002-wine-{}", std::process::id()));
    fs::create_dir(&root).unwrap();
    let p = root.join("42");
    fs::create_dir(&p).unwrap();
    let wine = root.join("wine64");
    fs::write(&wine, b"binary").unwrap();
    symlink(wine, p.join("exe")).unwrap();
    fs::write(
        p.join("stat"),
        format!("42 (wine64) S {} 10", vec!["0"; 18].join(" ")),
    )
    .unwrap();
    fs::write(p.join("cgroup"), b"0::/user.slice/test.scope").unwrap();
    fs::write(p.join("cmdline"), b"wine64\0C:\\Games\\Old\\old.exe\0").unwrap();
    fs::write(p.join("environ"), b"WINEPREFIX=/tmp/example\0").unwrap();
    let mut inv = Inventory::new(root.clone(), unsafe { libc::geteuid() });
    inv.reconcile().unwrap();
    fs::remove_file(p.join("environ")).unwrap();
    fs::write(p.join("cmdline"), b"wine64\0C:\\Games\\New\\new.exe\0").unwrap();
    inv.reconcile().unwrap();
    assert!(!inv.complete(), "missing evidence is local to this process");
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn dry_run_uses_no_configuration_or_lact() {
    let output = std::process::Command::new(env!("CARGO_BIN_EXE_slactlib-watch"))
        .args(["--dry-run", "--fallback", "--manual-only", "--seconds", "0"])
        .env("XDG_CONFIG_HOME", "invalid-relative-config-path")
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let ready: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(ready["backend"], "scan+pidfd");
    assert_eq!(ready["mode"], "DESKTOP");
}
