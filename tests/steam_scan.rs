use slactlib::{
    policy::Mode,
    process::{classify, scan_at, scan_at_with},
};
use std::{
    fs,
    os::unix::fs::symlink,
    path::PathBuf,
    sync::atomic::{AtomicUsize, Ordering},
};

static NEXT: AtomicUsize = AtomicUsize::new(0);

struct Fixture(PathBuf);
impl Fixture {
    fn new() -> Self {
        let path = std::env::temp_dir().join(format!(
            "lact-steam-scan-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
        fs::create_dir(&path).unwrap();
        Self(path)
    }
    fn process(&self, pid: u32, exe: &str, scope: &str, env: &[u8], cmd: &[u8]) -> PathBuf {
        let dir = self.0.join(pid.to_string());
        fs::create_dir(&dir).unwrap();
        fs::write(
            dir.join("stat"),
            format!("{pid} (test) S {} 42", vec!["0"; 18].join(" ")),
        )
        .unwrap();
        symlink(exe, dir.join("exe")).unwrap();
        fs::write(dir.join("cgroup"), scope).unwrap();
        fs::write(dir.join("environ"), env).unwrap();
        fs::write(dir.join("cmdline"), cmd).unwrap();
        dir
    }
    fn mode(&self) -> Mode {
        classify(&scan_at(&self.0).unwrap(), &[], &[], true)
    }
}
impl Drop for Fixture {
    fn drop(&mut self) {
        fs::remove_dir_all(&self.0).unwrap();
    }
}

const SCOPE: &str = "0::/user.slice/app-steam-app2156000123-34567.scope";
const ENV: &[u8] = b"SteamAppId=2156000123\0SteamGameId=9223372036854775809\0";
const REVERSED: &[u8] = b"SteamGameId=9223372036854775809\0SteamAppId=2156000123\0";

#[test]
fn actual_scope_and_both_id_orders() {
    for env in [ENV, REVERSED] {
        let f = Fixture::new();
        f.process(
            34567,
            "/home/u/Steam/steamapps/common/Silver Palace/SilverPalaceClient.exe",
            SCOPE,
            env,
            b"",
        );
        assert_eq!(f.mode(), Mode::Game);
    }
    let f = Fixture::new();
    f.process(
        34567,
        "/usr/bin/wine64",
        SCOPE,
        REVERSED,
        b"/usr/bin/wine64\0C:\\Games\\SilverPalaceClient-Win64-Shipping.exe\0--flag\0",
    );
    assert_eq!(f.mode(), Mode::Game);
}

#[test]
fn rejects_malformed_mismatched_and_inherited_signals() {
    for scope in [
        "0::/app-steam-app2156000124-34567.scope",
        "0::/app-steam-app21560001230-34567.scope",
        "0::/app-steam-app2156000123-x.scope",
        "0::/app-steam-app2156000123-0.scope",
        "0::/app-steam-app2156000123-34567.scope.extra",
        "0::/not-app-steam-app2156000123-34567.scope",
        "0::/app-steam-app0-34567.scope",
    ] {
        let f = Fixture::new();
        f.process(34567, "/home/u/steamapps/common/Game/game", scope, ENV, b"");
        assert_eq!(f.mode(), Mode::Desktop, "{scope}");
    }
    for env in [
        b"SteamAppId=0\0SteamGameId=bad\0".as_slice(),
        b"SteamAppId=21560001230\0SteamGameId=9223372036854775809\0",
    ] {
        let f = Fixture::new();
        f.process(34567, "/home/u/steamapps/common/Game/game", SCOPE, env, b"");
        assert_eq!(f.mode(), Mode::Desktop);
    }
    for name in [
        "GameLauncher.exe",
        "monitor.exe",
        "winedevice.exe",
        "services.exe",
    ] {
        let f = Fixture::new();
        f.process(
            34567,
            "/usr/bin/wine64",
            SCOPE,
            ENV,
            format!("/usr/bin/wine64\0C:\\Games\\{name}\0").as_bytes(),
        );
        assert_eq!(f.mode(), Mode::Desktop, "{name}");
    }
}

#[test]
fn missing_relevant_evidence_is_an_error_but_irrelevant_environment_is_not_needed() {
    for field in ["environ", "cmdline"] {
        let f = Fixture::new();
        let dir = f.process(
            34567,
            "/usr/bin/wine64",
            SCOPE,
            ENV,
            b"/usr/bin/wine64\0C:\\Games\\game.exe\0",
        );
        fs::remove_file(dir.join(field)).unwrap();
        assert!(scan_at(&f.0).is_err(), "{field}");
    }
    let f = Fixture::new();
    let dir = f.process(
        123,
        "/usr/bin/shell",
        "0::/user.slice/shell.scope",
        b"",
        b"",
    );
    fs::remove_file(dir.join("environ")).unwrap();
    assert_eq!(f.mode(), Mode::Desktop);
}

fn denied_exe(path: &std::path::Path) -> std::io::Result<PathBuf> {
    if path.file_name().unwrap() == "exe" {
        Err(std::io::ErrorKind::PermissionDenied.into())
    } else {
        fs::read_link(path)
    }
}

fn identity(f: &Fixture, comm: &str, argv0: &str, scope: &str) {
    let dir = f.process(
        34567,
        "/usr/bin/placeholder",
        scope,
        ENV,
        format!("{argv0}\0secret-argument\0").as_bytes(),
    );
    fs::write(
        dir.join("stat"),
        format!("34567 ({comm}) S {} 42", vec!["0"; 18].join(" ")),
    )
    .unwrap();
    fs::write(dir.join("comm"), format!("{comm}\n")).unwrap();
}

#[test]
fn inaccessible_unrelated_desktop_processes_do_not_block() {
    for (comm, argv0) in [
        ("systemd", "/usr/lib/systemd/systemd"),
        ("kwin_wayland", "/usr/bin/kwin_wayland"),
        (
            "polkit-kde-auth",
            "/usr/lib/polkit-kde-authentication-agent-1",
        ),
        ("gsr-kms-server", "/usr/bin/gsr-kms-server"),
        ("sd-pam", "sd-pam"),
    ] {
        let f = Fixture::new();
        identity(&f, comm, argv0, "0::/user.slice/session.scope");
        for manual in [vec![], vec!["unrelated-game".into()]] {
            assert!(
                scan_at_with(&f.0, &manual, true, denied_exe).is_ok(),
                "{comm}"
            );
        }
    }
}

#[test]
fn inaccessible_relevant_or_ambiguous_evidence_fails_closed() {
    for (comm, argv0, scope, manual) in [
        ("game", "/home/u/steamapps/common/Game/game", SCOPE, vec![]),
        ("wine64", "/usr/bin/wine64", SCOPE, vec![]),
        ("steam", "/usr/bin/steam", SCOPE, vec![]),
        (
            "game",
            "/usr/bin/game",
            "0::/session.scope",
            vec!["game".into()],
        ),
        (
            "altered",
            "/usr/bin/game",
            "0::/session.scope",
            vec!["game".into()],
        ),
        (
            "game",
            "/usr/bin/other",
            "0::/session.scope",
            vec!["game".into()],
        ),
        (
            "wine64",
            "/usr/bin/wine64",
            "0::/session.scope",
            vec!["game.exe".into()],
        ),
        (
            "long-game-nam",
            "/usr/bin/long-game-name",
            "0::/session.scope",
            vec!["long-game-name".into()],
        ),
    ] {
        let f = Fixture::new();
        identity(&f, comm, argv0, scope);
        let err = scan_at_with(&f.0, &manual, true, denied_exe).unwrap_err();
        assert!(
            err.to_string().contains("34567") && err.to_string().contains("exe"),
            "{err}"
        );
        assert!(!err.to_string().contains("secret-argument"));
    }
}

#[test]
fn each_steam_id_can_match_independently_in_either_order() {
    for (id, other) in [("SteamAppId", "SteamGameId"), ("SteamGameId", "SteamAppId")] {
        for reverse in [false, true] {
            let f = Fixture::new();
            let entries = [format!("{id}=9223372036854775809"), format!("{other}=123")];
            let env = if reverse {
                format!("{}\0{}\0", entries[1], entries[0])
            } else {
                format!("{}\0{}\0", entries[0], entries[1])
            };
            f.process(
                34567,
                "/home/u/steamapps/common/Game/game",
                "0::/user.slice/app-steam-app9223372036854775809-34567.scope",
                env.as_bytes(),
                b"",
            );
            assert_eq!(f.mode(), Mode::Game);
        }
    }
}

#[test]
fn inaccessible_evidence_and_exiting_processes() {
    let f = Fixture::new();
    identity(
        &f,
        "systemd",
        "/usr/lib/systemd/systemd",
        "0::/session.scope",
    );
    let dir = f.0.join("34567");
    fs::remove_file(dir.join("comm")).unwrap();
    assert!(scan_at_with(&f.0, &["game".into()], false, denied_exe).is_err());
    assert!(scan_at_with(&f.0, &[], false, denied_exe).is_ok());

    let result = scan_at_with(&f.0, &[], true, |path| {
        fs::remove_dir_all(path.parent().unwrap()).unwrap();
        Err(std::io::ErrorKind::NotFound.into())
    })
    .unwrap();
    assert!(result.is_empty());
}

#[test]
fn disabled_steam_does_not_require_exe_for_unselected_scope() {
    let f = Fixture::new();
    identity(&f, "game", "/usr/bin/game", SCOPE);
    assert!(scan_at_with(&f.0, &[], false, denied_exe).is_ok());
    assert!(scan_at_with(&f.0, &["game".into()], false, denied_exe).is_err());
}
