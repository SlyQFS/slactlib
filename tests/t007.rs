use sha2::{Digest, Sha256};
use slactlib::{
    backup::{self, Kind, Phase, Store},
    ipc::Client,
};
use std::{
    collections::BTreeMap,
    fs,
    io::{BufRead, BufReader, Write},
    os::unix::{
        fs::{DirBuilderExt, PermissionsExt},
        net::UnixListener,
    },
    path::{Path, PathBuf},
    process::Command,
    thread,
};

fn root() -> PathBuf {
    let path = std::env::temp_dir().join(format!("slactlib-t007-{}", backup::nonce()));
    fs::create_dir(&path).unwrap();
    path
}

fn capture(
    root: &Path,
    profiles: BTreeMap<String, i32>,
    current: Option<&str>,
) -> anyhow::Result<backup::Snapshot> {
    let sock = root.join("fake.sock");
    let listener = UnixListener::bind(&sock).unwrap();
    let current = current.map(str::to_owned);
    let server = thread::spawn(move || {
        let (mut stream, _) = listener.accept().unwrap();
        let mut reader = BufReader::new(stream.try_clone().unwrap());
        loop {
            let mut line = String::new();
            if reader.read_line(&mut line).unwrap() == 0 {
                break;
            }
            let req: serde_json::Value = serde_json::from_str(&line).unwrap();
            let data = match req["command"].as_str().unwrap() {
                "list_profiles" => serde_json::json!({
                    "profiles": profiles.keys().map(|n| (n.clone(), serde_json::Value::Null))
                        .collect::<BTreeMap<_, _>>(),
                    "current_profile":current,"auto_switch":true
                }),
                "get_profile" => {
                    let name = req["args"]["name"].as_str();
                    let cap = name.map(|n| profiles[n]).unwrap_or(99);
                    serde_json::json!({"gpus":{"1002:1234-0000:01:00.0":{"power_cap":cap}},
                        "hooks":{"activated":"private-hook"},"rule":{"private":"secret"}})
                }
                command => panic!("unexpected command {command}"),
            };
            writeln!(stream, "{}", serde_json::json!({"status":"ok","data":data})).unwrap();
        }
    });
    let mut client = Client::connect(&sock).unwrap();
    let result = backup::capture(&mut client, root);
    drop(client);
    server.join().unwrap();
    fs::remove_file(sock).unwrap();
    result
}

fn profiles(names: &[(&str, i32)]) -> BTreeMap<String, i32> {
    names.iter().map(|(n, v)| (n.to_string(), *v)).collect()
}

fn compare(root: &Path, id: &str) -> String {
    let output = Command::new(env!("CARGO_BIN_EXE_slactlib"))
        .args(["backup", "compare", id])
        .env("XDG_STATE_HOME", root.join("state"))
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    String::from_utf8(output.stdout).unwrap()
}

#[test]
fn c01_all_names_and_baseline_are_separate_and_redacted() {
    let root = root();
    let snapshot = capture(
        &root,
        profiles(&[
            ("Desktop", 100),
            ("Gaming", 200),
            ("AI", 300),
            ("Rendering", 250),
            ("Default", 150),
            (" default ", 160),
            ("Игры 🎮", 170),
        ]),
        Some("Игры 🎮"),
    )
    .unwrap();
    let value = serde_json::to_value(snapshot).unwrap();
    assert_eq!(value["profiles"].as_object().unwrap().len(), 7);
    assert_eq!(value["baseline"]["1002:1234-0000:01:00.0"]["power_cap"], 99);
    assert_eq!(
        value["profiles"]["Default"]["1002:1234-0000:01:00.0"]["power_cap"],
        150
    );
    let text = value.to_string();
    assert!(!text.contains("private-hook") && !text.contains("secret"));
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn c02_union_reports_changes_and_power_cap() {
    let root = root();
    let before = capture(
        &root,
        profiles(&[("Desktop", 100), ("Gaming", 200), ("AI", 300)]),
        None,
    )
    .unwrap();
    let after = capture(
        &root,
        profiles(&[("Desktop", 100), ("Gaming", 220), ("Rendering", 250)]),
        None,
    )
    .unwrap();
    let store = Store::open_at(&root.join("state")).unwrap();
    let id = store.begin(Kind::Manual, before).unwrap();
    store.finish(&id, Some(after), true).unwrap();
    let text = compare(&root, &id);
    for expected in [
        "Profile \"Desktop\": Unchanged",
        "Profile \"Gaming\": Modified",
        "Profile \"AI\": Removed",
        "Profile \"Rendering\": Added",
        "200 -> 220",
    ] {
        assert!(text.contains(expected), "{expected}: {text}");
    }
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn c03_exact_names_and_control_rejection() {
    let root = root();
    let snap = capture(
        &root,
        profiles(&[("Game", 1), ("game", 2), (" Game ", 3), ("默认", 4)]),
        Some("Game"),
    )
    .unwrap();
    assert_eq!(
        serde_json::to_value(snap).unwrap()["profiles"]
            .as_object()
            .unwrap()
            .len(),
        4
    );
    assert!(capture(&root, profiles(&[("bad\nname", 1)]), None).is_err());
    assert!(capture(&root, profiles(&[("bad\u{1b}[31m", 1)]), None).is_err());
    fs::remove_dir_all(root).unwrap();
}

// A literal v1 payload, in the field order used by the original serializer.
fn legacy(root: &Path) -> String {
    let id = backup::nonce();
    let dir = root.join("state/slactlib/backups").join(&id);
    fs::DirBuilder::new().mode(0o700).create(&dir).unwrap();
    let record = format!(
        r#"{{"version":1,"id":"{id}","kind":"manual","phase":"before","complete":false,"snapshot":{{"rules":{{"games":[],"work":[],"work_enabled":false,"steam":true}},"profiles":{{"DESKTOP":{{}},"Default":{{}},"GAME":null,"WORK":null}},"lact":{{"auto_switch":true,"current":"other"}},"gpu_partial":false}}}}"#
    );
    let digest = format!("{:x}", Sha256::digest(record.as_bytes()));
    let file = dir.join("before.json");
    fs::write(
        &file,
        format!(r#"{{"record":{record},"sha256":"{digest}"}}"#),
    )
    .unwrap();
    fs::set_permissions(file, fs::Permissions::from_mode(0o600)).unwrap();
    id
}

#[test]
fn c04_v1_checksum_restore_and_mixed_coverage() {
    let root = root();
    let store = Store::open_at(&root.join("state")).unwrap();
    let id = legacy(&root);
    let shown = Command::new(env!("CARGO_BIN_EXE_slactlib"))
        .args(["backup", "show", &id, "before"])
        .env("XDG_STATE_HOME", root.join("state"))
        .output()
        .unwrap();
    assert!(shown.status.success());
    let shown: serde_json::Value = serde_json::from_slice(&shown.stdout).unwrap();
    assert!(shown["snapshot"]["profiles"].get("Default").is_some());
    assert_eq!(shown["snapshot"]["lact"]["current"], "other");
    let mut settings = slactlib::config::Settings::default();
    store
        .read(&id, Phase::Before)
        .unwrap()
        .snapshot
        .unwrap()
        .rules
        .apply(&mut settings);
    let after = capture(&root, profiles(&[("Desktop", 100), ("AI", 300)]), None).unwrap();
    store.finish(&id, Some(after), true).unwrap();
    let text = compare(&root, &id);
    assert!(text.contains("Profile \"AI\": Not captured"), "{text}");
    assert!(
        text.contains("Unknown") || text.contains("Partial"),
        "{text}"
    );
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn c05_corrupt_legacy_checksum_is_rejected() {
    let root = root();
    let store = Store::open_at(&root.join("state")).unwrap();
    let id = legacy(&root);
    let file = root
        .join("state/slactlib/backups")
        .join(&id)
        .join("before.json");
    let text = fs::read_to_string(&file)
        .unwrap()
        .replace("\"steam\":true", "\"steam\":false");
    fs::write(file, text).unwrap();
    assert!(store.read(&id, Phase::Before).is_err());
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn c06_partial_gpu_never_reports_global_unchanged() {
    let root = root();
    let mut before = capture(&root, profiles(&[("AI", 100)]), None).unwrap();
    before.gpu_partial = true;
    let store = Store::open_at(&root.join("state")).unwrap();
    let id = store.begin(Kind::Manual, before.clone()).unwrap();
    store.finish(&id, Some(before), true).unwrap();
    let text = compare(&root, &id);
    assert!(
        text.contains("Partial") && !text.contains("Profile \"AI\": Unchanged"),
        "{text}"
    );
    let mut changed = capture(&root, profiles(&[("AI", 120)]), None).unwrap();
    changed.gpu_partial = true;
    let id = store
        .begin(
            Kind::Manual,
            capture(&root, profiles(&[("AI", 100)]), None).unwrap(),
        )
        .unwrap();
    store.finish(&id, Some(changed), true).unwrap();
    let text = compare(&root, &id);
    assert!(
        text.contains("Profile \"AI\": Modified (Partial)") && text.contains("100 -> 120"),
        "{text}"
    );
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn c07_list_change_during_capture_is_rejected() {
    let root = root();
    let sock = root.join("fake.sock");
    let listener = UnixListener::bind(&sock).unwrap();
    let server = thread::spawn(move || {
        let (mut stream, _) = listener.accept().unwrap();
        let mut reader = BufReader::new(stream.try_clone().unwrap());
        let mut lists = 0;
        loop {
            let mut line = String::new();
            if reader.read_line(&mut line).unwrap() == 0 {
                break;
            }
            let req: serde_json::Value = serde_json::from_str(&line).unwrap();
            let data = match req["command"].as_str().unwrap() {
                "list_profiles" => {
                    lists += 1;
                    serde_json::json!({"profiles": if lists == 1 { serde_json::json!({}) }
                        else { serde_json::json!({"New":null}) }, "auto_switch":true,"current_profile":null})
                }
                "get_profile" => serde_json::json!({"gpus":{}}),
                cmd => panic!("unexpected {cmd}"),
            };
            writeln!(stream, "{}", serde_json::json!({"status":"ok","data":data})).unwrap();
        }
    });
    let mut client = Client::connect(&sock).unwrap();
    assert!(backup::capture(&mut client, &root).is_err());
    drop(client);
    server.join().unwrap();
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn c08_mismatch_keeps_actual_after_but_is_incomplete() {
    let root = root();
    let before = capture(&root, profiles(&[("Gaming", 100)]), None).unwrap();
    let after = capture(&root, profiles(&[("Gaming", 120)]), None).unwrap();
    let store = Store::open_at(&root.join("state")).unwrap();
    let result = backup::transaction_checked(
        &store,
        &mut (),
        before,
        |_| Ok(()),
        |_| Ok(after),
        |_| false,
    );
    assert!(result.is_err());
    let record = store.read(&store.list().unwrap()[0], Phase::After).unwrap();
    assert!(!record.complete);
    assert!(record.snapshot.unwrap().profiles.contains_key("Gaming"));
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn c09_profile_limits_and_terminal_controls() {
    let root = root();
    let many = (0..129).map(|i| (format!("name{i}"), 1)).collect();
    assert!(capture(&root, many, None).is_err());
    for name in ["x".repeat(257), "a\u{202e}b".into(), "a\u{7f}b".into()] {
        assert!(capture(&root, [(name, 1)].into_iter().collect(), None).is_err());
    }
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn c10_v2_corruption_and_unsafe_permissions_are_rejected() {
    let root = root();
    let snapshot = capture(&root, profiles(&[("Default", 100)]), None).unwrap();
    let store = Store::open_at(&root.join("state")).unwrap();
    let id = store.begin(Kind::Manual, snapshot).unwrap();
    let file = root
        .join("state/slactlib/backups")
        .join(&id)
        .join("before.json");
    fs::set_permissions(&file, fs::Permissions::from_mode(0o644)).unwrap();
    assert!(store.read(&id, Phase::Before).is_err());
    fs::set_permissions(&file, fs::Permissions::from_mode(0o600)).unwrap();
    let original = fs::read_to_string(&file).unwrap();
    let duplicate = original.replacen("\"version\": 2", "\"version\": 2, \"version\": 2", 1);
    assert_ne!(original, duplicate);
    fs::write(&file, duplicate).unwrap();
    assert!(store.read(&id, Phase::Before).is_err());
    let text = original.replace("100", "101");
    fs::write(file, text).unwrap();
    assert!(store.read(&id, Phase::Before).is_err());
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn c11_demo_and_help_do_not_write_state() {
    let root = root();
    for args in [vec!["--demo"], vec!["backup", "--help"]] {
        let output = Command::new(env!("CARGO_BIN_EXE_slactlib"))
            .args(args)
            .env("HOME", &root)
            .env("XDG_CONFIG_HOME", root.join("config"))
            .env("XDG_STATE_HOME", root.join("state"))
            .output()
            .unwrap();
        assert!(output.status.success());
    }
    assert!(!root.join("config").exists() && !root.join("state").exists());
    fs::remove_dir_all(root).unwrap();
}

fn capture_replay(root: &Path, gpus: serde_json::Value) -> backup::Snapshot {
    let sock = root.join("replay.sock");
    let listener = UnixListener::bind(&sock).unwrap();
    let server = thread::spawn(move || {
        let (mut stream, _) = listener.accept().unwrap();
        let mut reader = BufReader::new(stream.try_clone().unwrap());
        loop {
            let mut line = String::new();
            if reader.read_line(&mut line).unwrap() == 0 {
                break;
            }
            let req: serde_json::Value = serde_json::from_str(&line).unwrap();
            let data = match req["command"].as_str().unwrap() {
                "list_profiles" => serde_json::json!({
                    "profiles":{"Gaming":null},"current_profile":"Gaming","auto_switch":true
                }),
                "get_profile" => serde_json::json!({"gpus":gpus,"hooks":{"run":"secret"}}),
                cmd => panic!("unexpected command {cmd}"),
            };
            writeln!(stream, "{}", serde_json::json!({"status":"ok","data":data})).unwrap();
        }
    });
    let mut client = Client::connect(&sock).unwrap();
    let result = backup::capture(&mut client, root).unwrap();
    drop(client);
    server.join().unwrap();
    fs::remove_file(sock).unwrap();
    result
}

fn replay_gpu() -> serde_json::Value {
    serde_json::json!({"1002:1234-0000:01:00.0":{
        "fan_control_enabled":false,"pmfw_options":{"zero_rpm":true},
        "performance_level":"manual","voltage_offset":-50,"power_profile_mode_index":0
    }})
}

#[test]
fn c12_voltage_replay_and_new_power_cap() {
    let root = root();
    let before_gpu = replay_gpu();
    let mut after_gpu = before_gpu.clone();
    after_gpu["1002:1234-0000:01:00.0"]["power_cap"] = serde_json::json!(238.0);
    let before = capture_replay(&root, before_gpu);
    let after = capture_replay(&root, after_gpu);
    assert!(!before.gpu_partial && !after.gpu_partial);
    let store = Store::open_at(&root.join("state")).unwrap();
    let id = store.begin(Kind::Manual, before).unwrap();
    store.finish(&id, Some(after), true).unwrap();
    let text = compare(&root, &id);
    assert!(text.contains("Profile \"Gaming\": Modified"), "{text}");
    assert!(text.contains("power_cap: unset -> 238.0"), "{text}");
    assert!(!text.contains("not captured"), "{text}");
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn c13_voltage_must_be_numeric_and_partial_cap_is_unknown() {
    let root = root();
    let id = "1002:1234-0000:01:00.0";
    for invalid in [
        serde_json::json!("-50"),
        serde_json::json!({"value":-50}),
        serde_json::json!([-50]),
        serde_json::json!(true),
        serde_json::Value::Null,
    ] {
        let mut gpu = replay_gpu();
        gpu[id]["voltage_offset"] = invalid;
        let snap = capture_replay(&root, gpu);
        assert!(snap.gpu_partial);
        assert!(snap.baseline.as_ref().unwrap()[id]
            .get("voltage_offset")
            .is_none());
    }
    let mut nested = replay_gpu();
    nested[id]["pmfw_options"]["voltage_offset"] = serde_json::json!(-50);
    let snap = capture_replay(&root, nested);
    assert!(snap.gpu_partial);
    assert!(snap.baseline.as_ref().unwrap()[id]["pmfw_options"]
        .get("voltage_offset")
        .is_none());
    let store = Store::open_at(&root.join("state")).unwrap();
    let mut invalid = capture_replay(&root, replay_gpu());
    invalid.baseline.as_mut().unwrap()[id]["voltage_offset"] = serde_json::json!("-50");
    assert!(store.begin(Kind::Manual, invalid).is_err());

    let mut before_gpu = replay_gpu();
    before_gpu[id]["unknown_field"] = serde_json::json!(1);
    let mut after_gpu = before_gpu.clone();
    after_gpu[id]["power_cap"] = serde_json::json!(238.0);
    let before = capture_replay(&root, before_gpu);
    let after = capture_replay(&root, after_gpu);
    let pair = store.begin(Kind::Manual, before).unwrap();
    store.finish(&pair, Some(after), true).unwrap();
    let text = compare(&root, &pair);
    assert!(text.contains("Profile \"Gaming\": Partial"), "{text}");
    assert!(text.contains("power_cap: not captured -> 238.0"), "{text}");
    assert!(!text.contains("unset -> 238.0"), "{text}");
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn c14_legacy_rejects_voltage_even_with_valid_checksum() {
    let root = root();
    let store = Store::open_at(&root.join("state")).unwrap();
    let id = legacy(&root);
    let file = root
        .join("state/slactlib/backups")
        .join(&id)
        .join("before.json");
    let original = fs::read_to_string(&file).unwrap();
    let record = original
        .strip_prefix("{\"record\":")
        .unwrap()
        .split_once(",\"sha256\":")
        .unwrap()
        .0
        .replace(
            "\"DESKTOP\":{}",
            "\"DESKTOP\":{\"1002:1234-0000:01:00.0\":{\"voltage_offset\":-50}}",
        );
    let digest = format!("{:x}", Sha256::digest(record.as_bytes()));
    fs::write(
        &file,
        format!("{{\"record\":{record},\"sha256\":\"{digest}\"}}"),
    )
    .unwrap();
    assert!(store.read(&id, Phase::Before).is_err());
    fs::remove_dir_all(root).unwrap();
}
