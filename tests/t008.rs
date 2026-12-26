use slactlib::{
    config::{DesktopTarget, ProfileMappings, Settings},
    policy::Mode,
    setup,
};

#[test]
fn legacy_is_fixed_and_follow_has_no_idle_target() {
    let legacy = Settings::default();
    assert_eq!(legacy.target(Mode::Desktop), Some("DESKTOP"));
    let mappings = ProfileMappings {
        desktop: DesktopTarget::Follow,
        game: "Gaming".into(),
        work: Some("AI".into()),
    };
    let settings = Settings {
        mappings: Some(mappings),
        work_enabled: true,
        ..legacy
    };
    assert_eq!(settings.target(Mode::Desktop), None);
    assert_eq!(settings.target(Mode::Game), Some("Gaming"));
    assert_eq!(settings.target(Mode::Work), Some("AI"));
    settings.validate_mappings().unwrap();
}

#[test]
fn active_roles_cannot_share_a_name() {
    let mut settings = Settings {
        mappings: Some(ProfileMappings {
            desktop: DesktopTarget::Named("Desktop".into()),
            game: "Gaming".into(),
            work: Some("Gaming".into()),
        }),
        ..Settings::default()
    };
    settings.validate_mappings().unwrap();
    settings.work_enabled = true;
    assert!(settings.validate_mappings().is_err());
    settings.mappings.as_mut().unwrap().work = Some("gaming".into());
    settings.validate_mappings().unwrap(); // LACT names are case sensitive.
}

#[test]
fn suggestions_do_not_resolve_ambiguity_or_map_native_roles() {
    let names = ["GAME", "Gaming", "Desktop", "AI", "Rendering"].map(str::to_owned);
    assert_eq!(setup::suggest(Mode::Game, &names), ["GAME", "Gaming"]);
    assert_eq!(setup::suggest(Mode::Desktop, &names), ["Desktop"]);
    assert!(setup::suggest(Mode::Work, &names).is_empty());
}

#[test]
fn restore_clears_all_consent_even_for_same_mapping() {
    let mut settings = Settings {
        mappings: Some(ProfileMappings {
            desktop: DesktopTarget::Follow,
            game: "Gaming".into(),
            work: None,
        }),
        fingerprints: [("Gaming".into(), "approved".into())].into(),
        ..Settings::default()
    };
    let rules = slactlib::backup::Rules::from(&settings);
    rules.apply(&mut settings);
    assert!(settings.fingerprints.is_empty());
    assert_eq!(settings.target(Mode::Game), Some("Gaming"));
}

#[test]
fn inaccessible_candidate_does_not_break_other_processes() {
    use slactlib::observe::Inventory;
    use std::{fs, os::unix::fs::symlink};
    let root = std::env::temp_dir().join(format!("slactlib-t008-{}", slactlib::backup::nonce()));
    let exe = root.join("steamapps/common/Test/game");
    fs::create_dir_all(exe.parent().unwrap()).unwrap();
    fs::write(&exe, b"exe").unwrap();
    for pid in ["42", "43"] {
        let p = root.join(pid);
        fs::create_dir(&p).unwrap();
        symlink(&exe, p.join("exe")).unwrap();
        fs::write(
            p.join("stat"),
            format!("{pid} (game) S {} 10", vec!["0"; 18].join(" ")),
        )
        .unwrap();
        fs::write(p.join("cgroup"), b"0::/app-steam-app123-1.scope").unwrap();
    }
    fs::write(root.join("43/environ"), b"SteamAppId=123\0").unwrap();
    let mut inv = Inventory::new(root.clone(), unsafe { libc::geteuid() });
    inv.reconcile().unwrap();
    assert_eq!(
        inv.mode(
            &Settings {
                steam: true,
                ..Settings::default()
            },
            true
        ),
        Mode::Game
    );
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn missed_exec_same_inode_refreshes_candidate_evidence() {
    use slactlib::observe::Inventory;
    use std::{fs, os::unix::fs::symlink};
    let root = std::env::temp_dir().join(format!("slactlib-t008-{}", slactlib::backup::nonce()));
    let exe = root.join("steamapps/common/Test/game");
    fs::create_dir_all(exe.parent().unwrap()).unwrap();
    fs::write(&exe, b"exe").unwrap();
    let p = root.join("42");
    fs::create_dir(&p).unwrap();
    symlink(exe, p.join("exe")).unwrap();
    fs::write(
        p.join("stat"),
        format!("42 (game) S {} 10", vec!["0"; 18].join(" ")),
    )
    .unwrap();
    fs::write(p.join("cgroup"), b"0::/app-steam-app123-1.scope").unwrap();
    fs::write(p.join("environ"), b"SteamAppId=123\0").unwrap();
    let mut inv = Inventory::new(root.clone(), unsafe { libc::geteuid() });
    let settings = Settings {
        steam: true,
        ..Settings::default()
    };
    inv.reconcile().unwrap();
    assert_eq!(inv.mode(&settings, true), Mode::Game);
    assert_eq!(
        inv.reason(Mode::Game, &settings, true),
        "Steam cgroup and matching App ID"
    );
    fs::write(p.join("environ"), b"SteamAppId=456\0").unwrap();
    inv.reconcile().unwrap();
    assert_eq!(inv.mode(&settings, true), Mode::Desktop);
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn doctor_explains_ambiguity_and_native_rules_without_exposing_commands() {
    let state: slactlib::ipc::Profiles = serde_json::from_value(serde_json::json!({
        "profiles":{"GAME":null,"Gaming":{"process":"private-rule"},"AI":null},
        "profile_hooks":{"Gaming":{"activated":"private-hook"}},
        "current_profile":"AI","auto_switch":true
    }))
    .unwrap();
    let report = slactlib::doctor::report(&state, &Settings::default());
    assert!(report.iter().any(|s| s.contains("ambiguous")));
    assert!(report.iter().any(|s| s.contains("native rules")));
    assert!(!report.join("\n").contains("private-"));
}

#[test]
fn capture_rejects_profile_edit_without_list_change() {
    use std::{
        fs,
        io::{BufRead, BufReader, Write},
        os::unix::net::UnixListener,
        thread,
    };
    let dir = std::env::temp_dir().join(format!("slactlib-t008-{}", slactlib::backup::nonce()));
    fs::create_dir(&dir).unwrap();
    let sock = dir.join("ipc.sock");
    let listener = UnixListener::bind(&sock).unwrap();
    let server = thread::spawn(move || {
        let (mut stream, _) = listener.accept().unwrap();
        let mut reader = BufReader::new(stream.try_clone().unwrap());
        let mut named = 0;
        loop {
            let mut line = String::new();
            if reader.read_line(&mut line).unwrap() == 0 {
                break;
            }
            let req: serde_json::Value = serde_json::from_str(&line).unwrap();
            let data = match req["command"].as_str().unwrap() {
                "list_profiles" => {
                    serde_json::json!({"profiles":{"Gaming":null},"auto_switch":true,"current_profile":null})
                }
                "get_profile" => {
                    if req["args"]["name"] == "Gaming" {
                        named += 1;
                    }
                    serde_json::json!({"gpus":{},"rule":null,"hooks":{},"revision":named})
                }
                c => panic!("unexpected command {c}"),
            };
            writeln!(stream, "{}", serde_json::json!({"status":"ok","data":data})).unwrap();
        }
    });
    let mut client = slactlib::ipc::Client::connect(&sock).unwrap();
    let result = slactlib::backup::capture(&mut client, &dir);
    drop(client);
    server.join().unwrap();
    assert!(
        result.is_err(),
        "a changing profile must not be a coherent backup"
    );
    fs::remove_dir_all(dir).unwrap();
}

#[test]
fn new_setup_never_creates_duplicates_of_native_names() {
    use std::{
        fs,
        io::{BufRead, BufReader, Write},
        os::unix::net::UnixListener,
        thread,
    };
    let dir = std::env::temp_dir().join(format!("slactlib-t008-{}", slactlib::backup::nonce()));
    fs::create_dir(&dir).unwrap();
    let sock = dir.join("ipc.sock");
    let listener = UnixListener::bind(&sock).unwrap();
    let server =
        thread::spawn(move || {
            let (mut stream, _) = listener.accept().unwrap();
            let mut reader = BufReader::new(stream.try_clone().unwrap());
            let mut line = String::new();
            reader.read_line(&mut line).unwrap();
            assert_eq!(
                serde_json::from_str::<serde_json::Value>(&line).unwrap()["command"],
                "list_profiles"
            );
            writeln!(stream, "{}", serde_json::json!({"status":"ok","data":{
            "profiles":{"Desktop":null,"Gaming":null},"auto_switch":true,"current_profile":null
        }})).unwrap();
        });
    let mut client = slactlib::ipc::Client::connect(&sock).unwrap();
    assert!(setup::preview_mapped(
        &mut client,
        &Settings::default(),
        &["DESKTOP".into(), "GAME".into()].into()
    )
    .is_err());
    drop(client);
    server.join().unwrap();
    fs::remove_dir_all(dir).unwrap();
}

#[test]
fn config_and_lock_do_not_follow_links() {
    use slactlib::config::{self, Lock};
    use std::{
        fs,
        os::unix::fs::{symlink, PermissionsExt},
    };
    let root = std::env::temp_dir().join(format!("slactlib-t008-{}", slactlib::backup::nonce()));
    fs::create_dir(&root).unwrap();
    let target = root.join("victim");
    fs::write(&target, serde_json::to_vec(&Settings::default()).unwrap()).unwrap();
    fs::set_permissions(&target, fs::Permissions::from_mode(0o644)).unwrap();
    symlink(&target, root.join("config.json")).unwrap();
    symlink(&target, root.join("instance.lock")).unwrap();
    assert!(config::load(&root).is_err());
    assert!(Lock::acquire(&root).is_err());
    assert_eq!(
        fs::metadata(target).unwrap().permissions().mode() & 0o777,
        0o644
    );
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn only_previously_relevant_unreadable_processes_block_downgrade() {
    use slactlib::observe::Inventory;
    use std::{fs, os::unix::fs::symlink};
    let root = std::env::temp_dir().join(format!("slactlib-t008-{}", slactlib::backup::nonce()));
    let exe = root.join("steamapps/common/Test/game");
    fs::create_dir_all(exe.parent().unwrap()).unwrap();
    fs::write(&exe, b"exe").unwrap();
    for pid in ["42", "43"] {
        let p = root.join(pid);
        fs::create_dir(&p).unwrap();
        symlink(&exe, p.join("exe")).unwrap();
        fs::write(
            p.join("stat"),
            format!("{pid} (game) S {} 10", vec!["0"; 18].join(" ")),
        )
        .unwrap();
        fs::write(p.join("cgroup"), b"0::/app-steam-app123-1.scope").unwrap();
    }
    fs::write(root.join("43/environ"), b"SteamAppId=123\0").unwrap();
    let settings = Settings {
        steam: true,
        ..Settings::default()
    };
    let mut inv = Inventory::new(root.clone(), unsafe { libc::geteuid() });
    inv.reconcile().unwrap();
    assert!(!inv.complete());
    assert_eq!(inv.uncertain_mode(&settings, true), Mode::Desktop);
    fs::remove_file(root.join("43/environ")).unwrap();
    inv.reconcile().unwrap();
    assert_eq!(inv.uncertain_mode(&settings, true), Mode::Game);
    fs::remove_dir_all(root.join("43")).unwrap();
    inv.reconcile().unwrap();
    assert_eq!(inv.uncertain_mode(&settings, true), Mode::Desktop);
    fs::remove_dir_all(root).unwrap();
}
