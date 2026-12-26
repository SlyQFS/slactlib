use slactlib::{
    policy::Mode,
    process::{classify, Process},
};

fn candidate(name: &str, path: Option<&str>, scope: &str) -> Process {
    Process {
        pid: 1,
        start: 1,
        name: name.into(),
        executable: path.map(str::to_owned),
        steam: Some("123".into()),
        steam_game: None,
        scope: scope.into(),
    }
}

fn mode(p: Process) -> Mode {
    classify(&[p], &[], &[], true)
}

#[test]
fn inherited_steam_signals_do_not_identify_games() {
    let scope = "0::/user.slice/app-steam-app123-34694.scope";
    for name in [
        "winedevice.exe",
        "services.exe",
        "svchost.exe",
        "explorer.exe",
        "steam.exe",
        "EpicWebHelper.exe",
        "GameLauncher.exe",
        "monitor",
        "pv-adverb",
        "python3.13",
        "unknown",
    ] {
        assert_eq!(mode(candidate(name, None, scope)), Mode::Desktop, "{name}");
    }
    for (name, path) in [
        (
            "pv-adverb",
            "/home/u/Steam/steamapps/common/SteamLinuxRuntime_sniper/_v2-entry-point/pv-adverb",
        ),
        ("python3.13", "/usr/bin/python3.13"),
        ("winedevice.exe", r"C:\windows\system32\winedevice.exe"),
        ("services.exe", r"C:\windows\system32\services.exe"),
        ("svchost.exe", r"C:\windows\system32\svchost.exe"),
        ("explorer.exe", r"C:\windows\explorer.exe"),
        ("steam.exe", r"C:\Program Files (x86)\Steam\steam.exe"),
        (
            "EpicWebHelper.exe",
            r"Z:\home\u\Steam\steamapps\common\Game\EpicWebHelper.exe",
        ),
        (
            "GameLauncher.exe",
            r"Z:\home\u\Steam\steamapps\common\Game\GameLauncher.exe",
        ),
        ("monitor", "/home/u/Steam/steamapps/common/Game/monitor"),
    ] {
        assert_eq!(
            mode(candidate(name, Some(path), scope)),
            Mode::Desktop,
            "{name}"
        );
    }
}

#[test]
fn requires_game_path_and_matching_steam_scope() {
    let path = "/home/u/Steam/steamapps/common/Some Game/game";
    let scope = "0::/user.slice/app-steam-app123-34694.scope";
    assert_eq!(mode(candidate("game", Some(path), scope)), Mode::Game);
    assert_eq!(
        mode(candidate(
            "game",
            Some(path),
            "0::/app-steam-app456-34694.scope"
        )),
        Mode::Desktop
    );
    assert_eq!(
        mode(candidate("game", Some(path), "0::/steam.slice")),
        Mode::Desktop
    );
    assert_eq!(
        mode(candidate("game", Some("/usr/bin/game"), scope)),
        Mode::Desktop
    );
    assert_eq!(
        mode(candidate(
            "game.exe",
            Some(r"Z:\home\u\Steam\steamapps\common\Game\game.exe"),
            scope
        )),
        Mode::Game
    );
    assert_eq!(
        mode(candidate(
            "game.exe",
            Some(r"C:\Games\Game\game.exe"),
            scope
        )),
        Mode::Game
    );
    assert_eq!(
        mode(candidate(
            "game.exe",
            Some(r"C:\windows\system32\game.exe"),
            scope
        )),
        Mode::Desktop
    );
}

#[test]
fn manual_selection_still_works_for_unknown_processes() {
    let p = candidate("unknown", None, "0::/app-steam-app123-34694.scope");
    assert_eq!(classify(&[p], &["unknown".into()], &[], true), Mode::Game);
}
