use slactlib::process::{scan_at, wine_executable};
use std::fs;

#[test]
fn missing_proc_is_not_an_empty_scan() {
    let dir = std::env::temp_dir().join(format!("lact-proc-test-{}", std::process::id()));
    fs::create_dir(&dir).unwrap();
    assert!(scan_at(&dir).unwrap().is_empty());
    assert!(scan_at(&dir.join("missing")).is_err());
    fs::remove_dir(dir).unwrap();
}

#[test]
fn wine_parses_only_the_program_argument() {
    assert_eq!(
        wine_executable(b"/usr/bin/wine64\0C:\\Games\\Game\\game.exe\0--flag\0").as_deref(),
        Some(r"C:\Games\Game\game.exe")
    );
    assert_eq!(
        wine_executable(b"C:\\windows\\system32\\services.exe\0").as_deref(),
        Some(r"C:\windows\system32\services.exe")
    );
    assert_eq!(
        wine_executable(b"/usr/bin/wine\0--option\0C:\\game.exe\0"),
        None
    );
    assert_eq!(wine_executable(b"/usr/bin/python\0C:\\game.exe\0"), None);
}

#[test]
fn failed_scan_breaks_exit_delay() {
    use slactlib::policy::{Mode, Planner};
    let mut planner = Planner::default();
    assert_eq!(planner.update(0, Mode::Game), Mode::Game);
    assert_eq!(planner.update(2, Mode::Desktop), Mode::Game);
    planner.scan_failed();
    assert_eq!(planner.update(20, Mode::Desktop), Mode::Game);
    assert_eq!(planner.update(22, Mode::Desktop), Mode::Desktop);
}
