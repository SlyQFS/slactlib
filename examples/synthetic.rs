//! Deterministic fake Steam process evidence; no real game or LACT connection.
use slactlib::{
    config::Settings,
    observe::Inventory,
    policy::{Mode, Planner},
};
use std::{
    fs,
    os::unix::fs::symlink,
    time::{Duration, Instant},
};

fn main() -> std::io::Result<()> {
    let root = std::env::temp_dir().join(format!("lact-t002-auto-{}", std::process::id()));
    fs::create_dir(&root)?;
    let exe = root.join("steamapps/common/Test/game");
    fs::create_dir_all(exe.parent().unwrap())?;
    fs::write(&exe, b"fixture")?;
    let settings = Settings {
        steam: true,
        ..Settings::default()
    };
    let mut inv = Inventory::new(root.clone(), unsafe { libc::geteuid() });
    inv.reconcile()?;
    let p = root.join("456");
    fs::create_dir(&p)?;
    fs::write(
        p.join("stat"),
        format!("456 (game) S {} 10", vec!["0"; 18].join(" ")),
    )?;
    symlink(&exe, p.join("exe"))?;
    fs::write(p.join("cgroup"), b"0::/app-steam-app123-456.scope")?;
    fs::write(p.join("environ"), b"SteamAppId=123\0")?;
    let event = Instant::now();
    inv.exec(456)?;
    assert_eq!(inv.mode(&settings, true), Mode::Game);
    println!("synthetic_auto_exec_us={}", event.elapsed().as_micros());
    fs::remove_dir_all(&p)?;
    let start = Instant::now();
    inv.reconcile()?;
    let mut plan = Planner::default();
    plan.update_ms(0, Mode::Game);
    assert_eq!(plan.update_ms(0, Mode::Desktop), Mode::Game);
    std::thread::sleep(Duration::from_secs(5));
    assert_eq!(
        plan.update_ms(start.elapsed().as_millis() as u64, Mode::Desktop),
        Mode::Desktop
    );
    println!("synthetic_exit_delay_ms={}", start.elapsed().as_millis());
    // Simulate an event missed by the connector; only a fallback scan sees it.
    let missing = root.join("789");
    fs::create_dir(&missing)?;
    fs::write(
        missing.join("stat"),
        format!("789 (game) S {} 20", vec!["0"; 18].join(" ")),
    )?;
    symlink(&exe, missing.join("exe"))?;
    fs::write(missing.join("cgroup"), b"0::/app-steam-app123-789.scope")?;
    fs::write(missing.join("environ"), b"SteamGameId=123\0")?;
    let start = Instant::now();
    std::thread::sleep(Duration::from_secs(5));
    inv.reconcile()?;
    assert_eq!(inv.mode(&settings, true), Mode::Game);
    println!(
        "synthetic_fallback_detection_ms={}",
        start.elapsed().as_millis()
    );
    fs::remove_dir_all(root)
}
