use slactlib::{
    backup::{self, Kind, Phase, Rules, Snapshot, Store},
    config::Settings,
};
use std::{
    collections::BTreeMap,
    fs,
    os::unix::fs::{symlink, PermissionsExt},
};

fn root() -> std::path::PathBuf {
    let path = std::env::temp_dir().join(format!("slactlib-t005-{}", backup::nonce()));
    fs::create_dir(&path).unwrap();
    path
}
fn snapshot() -> Snapshot {
    Snapshot {
        rules: Rules::from(&Settings {
            work: vec!["editor".into()],
            ..Settings::default()
        }),
        baseline: None,
        profiles: BTreeMap::new(),
        names_complete: true,
        lact: backup::LactState {
            auto_switch: true,
            current: backup::Current::Default,
        },
        gpu_partial: false,
    }
}

#[test]
fn private_round_trip_and_restore_does_not_trust_fingerprints() {
    let root = root();
    let store = Store::open_at(&root).unwrap();
    let id = store.begin(Kind::Manual, snapshot()).unwrap();
    assert!(store.read(&id, Phase::After).is_err());
    store.finish(&id, Some(snapshot()), true).unwrap();
    let record = store.read(&id, Phase::After).unwrap();
    let mut settings = Settings::default();
    settings.fingerprints.insert("WORK".into(), "old".into());
    record.snapshot.unwrap().rules.apply(&mut settings);
    assert_eq!(settings.work, ["editor"]);
    assert!(!settings.work_enabled);
    assert!(settings.fingerprints.is_empty());
    let dir = root.join("slactlib/backups");
    assert_eq!(
        fs::metadata(&dir).unwrap().permissions().mode() & 0o777,
        0o700
    );
    assert_eq!(
        fs::metadata(dir.join(&id).join("before.json"))
            .unwrap()
            .permissions()
            .mode()
            & 0o777,
        0o600
    );
    assert!(store.finish(&id, None, false).is_err());
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn damaged_records_and_paths_are_rejected() {
    let root = root();
    let store = Store::open_at(&root).unwrap();
    let id = store.begin(Kind::Apply, snapshot()).unwrap();
    assert!(store.read("../../config", Phase::Before).is_err());
    let file = root.join("slactlib/backups").join(&id).join("before.json");
    let mut bytes = fs::read(&file).unwrap();
    let pos = bytes.iter().position(|c| *c == b'e').unwrap();
    bytes[pos] = b'x';
    fs::write(&file, bytes).unwrap();
    assert!(store.read(&id, Phase::Before).is_err());
    fs::remove_file(&file).unwrap();
    symlink("/etc/passwd", &file).unwrap();
    assert!(store.read(&id, Phase::Before).is_err());
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn gpu_capture_drops_hooks_and_unknown_strings() {
    let value = serde_json::json!({"hooks":{"activated":"secret"}, "gpus":{
        "1002:1234-0000:01:00.0":{"power_cap":120.0,"unknown":"secret","performance_level":"auto"},
        "secret":{"power_cap":3}
    }});
    let saved = backup::gpu_settings(&value);
    let text = saved.to_string();
    assert!(text.contains("power_cap"));
    assert!(!text.contains("secret"));
    assert!(!text.contains("hooks"));
}

#[test]
fn failed_attempt_is_recorded_as_incomplete() {
    let root = root();
    let store = Store::open_at(&root).unwrap();
    let id = store.begin(Kind::Apply, snapshot()).unwrap();
    store.finish(&id, None, false).unwrap();
    let record = store.read(&id, Phase::After).unwrap();
    assert!(!record.complete);
    assert!(record.snapshot.is_none());
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn transaction_blocks_mutation_on_backup_failure_and_records_partial_error() {
    let root = root();
    let store = Store::open_at(&root).unwrap();
    let mut calls = 0;
    let result = backup::transaction(
        &store,
        &mut calls,
        snapshot(),
        |n| {
            *n += 1;
            Err::<(), _>("partial".into())
        },
        |_| Ok(snapshot()),
    );
    assert!(result.is_err());
    assert_eq!(calls, 1);
    let id = store.list().unwrap().pop().unwrap();
    assert!(!store.read(&id, Phase::After).unwrap().complete);
    let mut invalid = snapshot();
    invalid.rules.games.push("../bad".into());
    let result = backup::transaction(
        &store,
        &mut calls,
        invalid,
        |n| {
            *n += 1;
            Ok(())
        },
        |_| Ok(snapshot()),
    );
    assert!(result.is_err());
    assert_eq!(calls, 1);
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn unreadable_post_state_is_never_complete() {
    let root = root();
    let store = Store::open_at(&root).unwrap();
    let result = backup::transaction(
        &store,
        &mut (),
        snapshot(),
        |_| Ok(()),
        |_| Err(anyhow::anyhow!("offline")),
    );
    assert!(result.is_err());
    let record = store.read(&store.list().unwrap()[0], Phase::After).unwrap();
    assert!(!record.complete && record.snapshot.is_none());
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn unsafe_storage_is_rejected() {
    let root = root();
    let state = root.join("state");
    fs::create_dir(&state).unwrap();
    fs::set_permissions(&state, fs::Permissions::from_mode(0o777)).unwrap();
    assert!(Store::open_at(&state).is_err());
    fs::set_permissions(&state, fs::Permissions::from_mode(0o700)).unwrap();
    fs::create_dir(state.join("slactlib")).unwrap();
    fs::set_permissions(state.join("slactlib"), fs::Permissions::from_mode(0o755)).unwrap();
    assert!(Store::open_at(&state).is_err());
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn capture_reads_only_profiles_and_omits_hooks() {
    use slactlib::ipc::Client;
    use std::{
        io::{BufRead, BufReader, Write},
        os::unix::net::UnixListener,
        thread,
    };
    let root = root();
    let sock = root.join("fake.sock");
    let listener = UnixListener::bind(&sock).unwrap();
    let server = thread::spawn(move || {
        let (mut stream, _) = listener.accept().unwrap();
        let mut reader = BufReader::new(stream.try_clone().unwrap());
        loop {
            let mut line = String::new();
            if reader.read_line(&mut line).unwrap() == 0 {
                break;
            }
            let request: serde_json::Value = serde_json::from_str(&line).unwrap();
            let data = match request["command"].as_str().unwrap() {
                "list_profiles" => {
                    serde_json::json!({"profiles":{"DESKTOP":null}, "auto_switch":true,"current_profile":null})
                }
                "get_profile" => {
                    serde_json::json!({"gpus":{"1002:1234-0000:01:00.0":{"power_cap":120,"unknown":"secret"}},
                    "hooks":{"activated":"secret"},"rule":{"secret":"secret"}})
                }
                command => panic!("Unexpected write or command: {command}"),
            };
            writeln!(stream, "{}", serde_json::json!({"status":"ok","data":data})).unwrap();
        }
    });
    let mut client = Client::connect(&sock).unwrap();
    let captured = backup::capture(&mut client, &root).unwrap();
    assert!(captured.gpu_partial);
    assert!(!captured.profiles.contains_key("GAME"));
    let json = serde_json::to_string(&captured).unwrap();
    assert!(json.contains("power_cap") && !json.contains("secret") && !json.contains("hooks"));
    drop(client);
    server.join().unwrap();
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn partial_fake_apply_records_observed_profiles_without_gpu_commands() {
    use slactlib::{ipc::Client, setup};
    use std::{
        io::{BufRead, BufReader, Write},
        os::unix::net::UnixListener,
        thread,
    };
    let root = root();
    let sock = root.join("fake.sock");
    let listener = UnixListener::bind(&sock).unwrap();
    let server = thread::spawn(move || {
        let (mut stream, _) = listener.accept().unwrap();
        let mut reader = BufReader::new(stream.try_clone().unwrap());
        let mut desktop = false;
        loop {
            let mut line = String::new();
            if reader.read_line(&mut line).unwrap() == 0 {
                break;
            }
            let request: serde_json::Value = serde_json::from_str(&line).unwrap();
            let reply = match request["command"].as_str().unwrap() {
                "list_profiles" => serde_json::json!({"status":"ok","data":{
                    "profiles": if desktop { serde_json::json!({"DESKTOP":null}) } else { serde_json::json!({}) },
                    "current_profile":null,"auto_switch":true
                }}),
                "get_profile" => {
                    serde_json::json!({"status":"ok","data":{"gpus":{},"rule":null,"hooks":{}}})
                }
                "create_profile" if request["args"]["name"] == "DESKTOP" => {
                    desktop = true;
                    serde_json::json!({"status":"ok","data":null})
                }
                "create_profile" => serde_json::json!({"status":"error"}),
                cmd => panic!("Unexpected command: {cmd}"),
            };
            writeln!(stream, "{reply}").unwrap();
        }
    });
    let mut client = Client::connect(&sock).unwrap();
    let store = Store::open_at(&root.join("state")).unwrap();
    let before = backup::capture(&mut client, &root).unwrap();
    let plan = setup::preview(&mut client, false).unwrap();
    let mut settings = Settings::default();
    let result = backup::transaction(
        &store,
        &mut client,
        before,
        |c| setup::apply(c, &plan, None, &mut settings).map_err(|e| e.to_string()),
        |c| backup::capture(c, &root),
    );
    assert!(result.is_err());
    let id = store.list().unwrap().pop().unwrap();
    let after = store.read(&id, Phase::After).unwrap();
    assert!(!after.complete);
    let snapshot = after.snapshot.unwrap();
    assert!(snapshot.profiles["DESKTOP"].is_some());
    assert!(!snapshot.profiles.contains_key("GAME"));
    drop(client);
    server.join().unwrap();
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn capture_rejects_symlinked_local_rules() {
    use slactlib::ipc::Client;
    use std::os::unix::net::UnixListener;
    let root = root();
    let listener = UnixListener::bind(root.join("fake.sock")).unwrap();
    let mut client = Client::connect(&root.join("fake.sock")).unwrap();
    fs::write(root.join("other"), b"{}").unwrap();
    symlink(root.join("other"), root.join("config.json")).unwrap();
    assert!(backup::capture(&mut client, &root).is_err());
    drop((client, listener));
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn read_only_cli_and_demo_do_not_create_state() {
    let root = root();
    let binary = env!("CARGO_BIN_EXE_slactlib");
    for args in [
        vec!["--demo"],
        vec!["backup", "list"],
        vec!["backup", "--help"],
    ] {
        let output = std::process::Command::new(binary)
            .args(args)
            .env("HOME", &root)
            .env("XDG_CONFIG_HOME", root.join("config"))
            .env("XDG_STATE_HOME", root.join("state"))
            .output()
            .unwrap();
        assert!(output.status.success());
    }
    assert!(!root.join("config").exists());
    assert!(!root.join("state").exists());
    fs::remove_dir_all(root).unwrap();
}
