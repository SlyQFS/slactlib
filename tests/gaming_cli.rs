#[path = "../src/gaming.rs"]
mod gaming;
#[path = "../src/rule_store.rs"]
mod rule_store;

use gaming::{execute, Operation};
use serde_json::{json, Value};
use slactlib::{
    config::{self, DesktopTarget, ProfileMappings, Settings},
    ipc::{fingerprint_value, Client, Session},
};
use std::{
    fs,
    io::{self, Cursor, Read, Write},
    os::unix::fs::PermissionsExt,
    path::{Path, PathBuf},
    sync::{Arc, Mutex},
};

static STATE_LOCK: Mutex<()> = Mutex::new(());

fn rule() -> Value {
    json!({"type":"and","filter":[{"type":"gamemode","filter":null},
        {"type":"process","filter":{"name":"game","args":"--example"}}]})
}
fn profile() -> Value {
    json!({"gpus":{"gpu":{"power_cap":123}},"rule":rule()})
}

#[test]
fn display_masks_nested_process_args_without_changing_the_saved_rule() {
    let original = json!({"type":"or","filter":[
        {"type":"process","filter":{"name":"game","args":"--secret-one"}},
        {"type":"and","filter":[
            {"type":"gamemode","filter":{"name":"other","args":"--secret-two"}},
            {"type":"process","filter":{"name":"plain","args":null}}
        ]}
    ]});
    let saved = original.clone();
    let displayed = gaming::display_rule(&original);
    let output = displayed.to_string();
    assert!(!output.contains("--secret-one"));
    assert!(!output.contains("--secret-two"));
    assert_eq!(displayed["filter"][0]["filter"]["args"], "[redacted]");
    assert_eq!(
        displayed["filter"][1]["filter"][0]["filter"]["args"],
        "[redacted]"
    );
    assert!(displayed["filter"][1]["filter"][1]["filter"]["args"].is_null());
    assert_eq!(original, saved);
    assert_eq!(
        saved["filter"][1]["filter"][0]["filter"]["args"],
        "--secret-two"
    );
}

struct Fake {
    name: String,
    profile: Value,
    auto: bool,
    hooks: Value,
    writes: usize,
    holds: usize,
    corrupt_after_write: bool,
    reject_write: bool,
    missing_hooks: bool,
    listed_rule: Option<Value>,
    version: String,
    block_config: Option<PathBuf>,
    profile_reads: usize,
    conflict_on_read: Option<usize>,
    held: bool,
}
struct Server {
    client: Client,
    state: Arc<Mutex<Fake>>,
}
struct FakeTransport {
    state: Arc<Mutex<Fake>>,
    request: Vec<u8>,
    response: Cursor<Vec<u8>>,
}
impl Read for FakeTransport {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        self.response.read(buf)
    }
}
impl Write for FakeTransport {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        self.request.extend_from_slice(bytes);
        if self.request.last() == Some(&b'\n') {
            let req: Value = serde_json::from_slice(&self.request).unwrap();
            self.request.clear();
            let mut s = self.state.lock().unwrap();
            let data = match req["command"].as_str().unwrap() {
                "system_info" => json!({"version":s.version}),
                "list_profiles" => json!({
                    "profiles":{(s.name.clone()):s.listed_rule.clone().unwrap_or_else(|| s.profile.get("rule").cloned().unwrap_or(Value::Null))},
                    "profile_hooks":if s.missing_hooks { json!({}) } else { json!({(s.name.clone()):s.hooks}) },
                    "auto_switch":s.auto,"current_profile":if s.held { &s.name } else { "Desktop" }
                }),
                "hold_profile" => {
                    s.holds += 1;
                    assert_eq!(req["args"]["name"], s.name);
                    assert!(s.auto && !s.held);
                    s.auto = false;
                    s.held = true;
                    json!(42)
                }
                "release_profile" => {
                    assert_eq!(req["args"]["cookie"], 42);
                    assert!(s.held);
                    s.auto = true;
                    s.held = false;
                    Value::Null
                }
                "get_profile" => {
                    assert_eq!(req["args"]["name"], s.name);
                    s.profile_reads += 1;
                    if s.conflict_on_read == Some(s.profile_reads) {
                        s.profile["gpus"]["gpu"]["power_cap"] = json!(456);
                    }
                    s.profile.clone()
                }
                "set_profile_rule" => {
                    assert_eq!(req["args"]["name"], s.name);
                    assert_eq!(req["args"]["hooks"], json!({}));
                    s.writes += 1;
                    if s.reject_write {
                        let mut response = serde_json::to_vec(&json!({"status":"error"})).unwrap();
                        response.push(b'\n');
                        self.response = Cursor::new(response);
                        return Ok(bytes.len());
                    }
                    if req["args"]["rule"].is_null() {
                        s.profile.as_object_mut().unwrap().remove("rule");
                    } else {
                        s.profile["rule"] = req["args"]["rule"].clone();
                    }
                    if s.corrupt_after_write {
                        s.profile["gpus"]["gpu"]["power_cap"] = json!(999);
                    }
                    if let Some(dir) = s.block_config.take() {
                        fs::rename(dir.join("config.json"), dir.join("config.saved")).unwrap();
                        fs::create_dir(dir.join("config.json")).unwrap();
                    }
                    Value::Null
                }
                other => panic!("unexpected IPC command {other}"),
            };
            let mut response = serde_json::to_vec(&json!({"status":"ok","data":data})).unwrap();
            response.push(b'\n');
            self.response = Cursor::new(response);
        }
        Ok(bytes.len())
    }
    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}
impl Server {
    fn new(_root: &Path) -> Self {
        let state = Arc::new(Mutex::new(Fake {
            name: "Gaming".into(),
            profile: profile(),
            auto: true,
            hooks: json!({}),
            writes: 0,
            holds: 0,
            corrupt_after_write: false,
            reject_write: false,
            missing_hooks: false,
            listed_rule: None,
            version: "0.10.2".into(),
            block_config: None,
            profile_reads: 0,
            conflict_on_read: None,
            held: false,
        }));
        let transport = FakeTransport {
            state: state.clone(),
            request: Vec::new(),
            response: Cursor::new(Vec::new()),
        };
        Self {
            client: Client::from_io(transport),
            state,
        }
    }
    fn run(&mut self, dir: &Path, op: Operation, apply: bool) -> anyhow::Result<()> {
        execute(&mut self.client, dir, op, apply, |_| Ok(()))
    }
}
fn state(root: &Path, name: &str) -> PathBuf {
    let path = root.join(name);
    fs::create_dir(&path).unwrap();
    fs::set_permissions(&path, fs::Permissions::from_mode(0o700)).unwrap();
    std::env::set_var("XDG_STATE_HOME", path.join("state"));
    let dir = path.join("config");
    let settings = Settings {
        mappings: Some(ProfileMappings {
            desktop: DesktopTarget::Follow,
            game: "Gaming".into(),
            work: None,
        }),
        fingerprints: [("Gaming".into(), fingerprint_value(&profile()).unwrap())].into(),
        ..Settings::default()
    };
    config::save(&dir, &settings).unwrap();
    path
}

#[test]
fn exclusive_and_restore_use_live_review_and_private_state() {
    let _state_lock = STATE_LOCK.lock().unwrap();
    let root =
        std::env::temp_dir().join(format!("slact-gaming-test-{}", slactlib::backup::nonce()));
    fs::create_dir(&root).unwrap();
    fs::set_permissions(&root, fs::Permissions::from_mode(0o700)).unwrap();

    let path = state(&root, "success");
    let dir = path.join("config");
    let mut server = Server::new(&path);
    server.run(&dir, Operation::Status, false).unwrap();
    server.run(&dir, Operation::Exclusive, false).unwrap();
    assert_eq!(server.state.lock().unwrap().writes, 0);
    server.run(&dir, Operation::Exclusive, true).unwrap();
    assert_eq!(server.state.lock().unwrap().writes, 1);
    assert_eq!(
        config::load(&dir).unwrap().fingerprints["Gaming"],
        fingerprint_value(&server.state.lock().unwrap().profile).unwrap()
    );
    assert_eq!(rule_store::load().unwrap().unwrap().rule, rule());
    let exclusive = config::load(&dir).unwrap();
    let mut session = Session::acquire_follow(
        &mut server.client,
        "Gaming",
        &exclusive.fingerprints["Gaming"],
    )
    .unwrap();
    session.check().unwrap();
    session.release().unwrap();
    drop(session);
    assert_eq!(
        exclusive.exclusive_approval.as_ref().unwrap().original_hash,
        fingerprint_value(&profile()).unwrap()
    );
    let mut draft = exclusive.clone();
    let mut rules = slactlib::backup::Rules::from(&draft);
    rules.games.push("another-game".into());
    rules.apply(&mut draft);
    assert_eq!(draft.exclusive_approval, exclusive.exclusive_approval);
    assert_eq!(
        draft.fingerprints["Gaming"],
        exclusive.fingerprints["Gaming"]
    );
    draft.validate_mappings().unwrap();
    server.run(&dir, Operation::Restore, true).unwrap();
    assert_eq!(server.state.lock().unwrap().profile, profile());
    assert!(rule_store::load().unwrap().is_none());
    assert!(config::load(&dir).unwrap().exclusive_approval.is_none());
    assert_eq!(
        config::load(&dir).unwrap().fingerprints["Gaming"],
        fingerprint_value(&profile()).unwrap()
    );
    drop(server);

    for already_restored in [false, true] {
        let path = state(
            &root,
            if already_restored {
                "restored-pending"
            } else {
                "interrupted-pending"
            },
        );
        let dir = path.join("config");
        let original_settings = config::load(&dir).unwrap();
        let mut server = Server::new(&path);
        server.run(&dir, Operation::Exclusive, true).unwrap();
        // Model interruption before the approval was saved, or after the
        // original rule was restored but before the pending file was cleared.
        config::save(&dir, &original_settings).unwrap();
        if already_restored {
            server.state.lock().unwrap().profile = profile();
        }
        server.run(&dir, Operation::Restore, true).unwrap();
        assert_eq!(server.state.lock().unwrap().profile, profile());
        assert_eq!(
            server.state.lock().unwrap().writes,
            if already_restored { 1 } else { 2 }
        );
        assert!(rule_store::load().unwrap().is_none());
        assert_eq!(config::load(&dir).unwrap(), original_settings);
    }

    let path = state(&root, "lost-pending");
    let dir = path.join("config");
    let mut server = Server::new(&path);
    server.run(&dir, Operation::Exclusive, true).unwrap();
    let pending = rule_store::load().unwrap().unwrap();
    rule_store::clear(&pending).unwrap();
    server.state.lock().unwrap().profile = profile();
    assert!(server.run(&dir, Operation::Exclusive, true).is_err());
    assert!(config::load(&dir).unwrap().exclusive_approval.is_some());
    assert_eq!(server.state.lock().unwrap().writes, 1);
    drop(server);

    let path = state(&root, "tampered-rule");
    let dir = path.join("config");
    let mut server = Server::new(&path);
    server.run(&dir, Operation::Exclusive, true).unwrap();
    let original = rule_store::load().unwrap().unwrap();
    let mut forged = original.clone();
    forged.rule["filter"][1]["filter"]["args"] = json!("--changed-secret");
    // Recalculate the disabled fingerprint and storage checksum too. The
    // independent approved fingerprint must still reject the changed args.
    let mut disabled_profile = profile();
    disabled_profile.as_object_mut().unwrap().remove("rule");
    forged.disabled_hash = fingerprint_value(&disabled_profile).unwrap();
    rule_store::clear(&original).unwrap();
    rule_store::save_in(&path.join("state"), &forged).unwrap();
    assert!(server.run(&dir, Operation::Restore, true).is_err());
    assert_eq!(server.state.lock().unwrap().writes, 1);
    assert_eq!(rule_store::load().unwrap(), Some(forged.clone()));
    rule_store::clear(&forged).unwrap();
    rule_store::save(&original).unwrap();
    server.state.lock().unwrap().hooks = json!({"deactivated":"hook"});
    assert!(server.run(&dir, Operation::Restore, true).is_err());
    assert_eq!(server.state.lock().unwrap().writes, 1);
    assert_eq!(rule_store::load().unwrap(), Some(original));
    server.state.lock().unwrap().hooks = json!({});
    server.run(&dir, Operation::Restore, true).unwrap();
    assert_eq!(server.state.lock().unwrap().profile, profile());
    drop(server);

    let path = state(&root, "refusal");
    let dir = path.join("config");
    let mut server = Server::new(&path);
    server.state.lock().unwrap().auto = false;
    assert!(server.run(&dir, Operation::Exclusive, true).is_err());
    server.state.lock().unwrap().auto = true;
    server.state.lock().unwrap().hooks = json!({"activated":"hook"});
    assert!(server.run(&dir, Operation::Exclusive, true).is_err());
    server.state.lock().unwrap().hooks = json!({});
    server.state.lock().unwrap().missing_hooks = true;
    assert!(server.run(&dir, Operation::Exclusive, true).is_err());
    server.state.lock().unwrap().missing_hooks = false;
    server.state.lock().unwrap().listed_rule = Some(Value::Null);
    assert!(server.run(&dir, Operation::Exclusive, true).is_err());
    server.state.lock().unwrap().listed_rule = None;
    server.state.lock().unwrap().version = "unknown".into();
    assert!(server.run(&dir, Operation::Exclusive, true).is_err());
    server.state.lock().unwrap().version = "0.10.1".into();
    assert!(execute(
        &mut server.client,
        &dir,
        Operation::Exclusive,
        true,
        |_| anyhow::bail!("cancelled")
    )
    .is_err());
    let shared = server.state.clone();
    assert!(
        execute(&mut server.client, &dir, Operation::Exclusive, true, |_| {
            shared.lock().unwrap().profile["gpus"]["gpu"]["power_cap"] = json!(456);
            Ok(())
        })
        .is_err()
    );
    assert!(rule_store::load().unwrap().is_none());
    assert_eq!(server.state.lock().unwrap().writes, 0);
    drop(server);

    let path = state(&root, "rejected-write");
    let dir = path.join("config");
    let mut server = Server::new(&path);
    server.state.lock().unwrap().reject_write = true;
    assert!(server.run(&dir, Operation::Exclusive, true).is_err());
    assert!(rule_store::load().unwrap().is_some());
    server.state.lock().unwrap().reject_write = false;
    server.run(&dir, Operation::Restore, true).unwrap();
    assert_eq!(server.state.lock().unwrap().writes, 1);
    assert!(rule_store::load().unwrap().is_none());
    drop(server);

    let path = state(&root, "restore-config-failure");
    let dir = path.join("config");
    let mut server = Server::new(&path);
    server.run(&dir, Operation::Exclusive, true).unwrap();
    server.state.lock().unwrap().block_config = Some(dir.clone());
    assert!(server.run(&dir, Operation::Restore, true).is_err());
    assert!(rule_store::load().unwrap().is_some());
    fs::remove_dir(dir.join("config.json")).unwrap();
    fs::rename(dir.join("config.saved"), dir.join("config.json")).unwrap();
    server.run(&dir, Operation::Restore, true).unwrap();
    assert_eq!(server.state.lock().unwrap().writes, 2);
    assert!(rule_store::load().unwrap().is_none());
    drop(server);

    let path = state(&root, "conflict");
    let dir = path.join("config");
    let mut server = Server::new(&path);
    server.state.lock().unwrap().corrupt_after_write = true;
    assert!(server.run(&dir, Operation::Exclusive, true).is_err());
    assert!(rule_store::load().unwrap().is_some());
    assert!(server.run(&dir, Operation::Restore, true).is_err());
    assert_eq!(server.state.lock().unwrap().writes, 1);
    drop(server);

    let path = state(&root, "last-live-conflict");
    let dir = path.join("config");
    let mut server = Server::new(&path);
    // Initial observation, pre-backup check, post-backup check, final check.
    server.state.lock().unwrap().conflict_on_read = Some(4);
    assert!(server.run(&dir, Operation::Exclusive, true).is_err());
    assert_eq!(server.state.lock().unwrap().writes, 0);
    assert!(rule_store::load().unwrap().is_some());
    drop(server);

    let path = state(&root, "config-failure");
    let dir = path.join("config");
    let mut server = Server::new(&path);
    server.state.lock().unwrap().block_config = Some(dir.clone());
    assert!(server.run(&dir, Operation::Exclusive, true).is_err());
    assert!(rule_store::load().unwrap().is_some());
    fs::remove_dir(dir.join("config.json")).unwrap();
    fs::rename(dir.join("config.saved"), dir.join("config.json")).unwrap();
    server.run(&dir, Operation::Restore, true).unwrap();
    assert_eq!(server.state.lock().unwrap().profile, profile());
    assert!(rule_store::load().unwrap().is_none());
    drop(server);
    approve_regressions(&root);
    fs::remove_dir_all(root).unwrap();
}

fn approve_regressions(root: &Path) {
    let path = state(root, "ordinary-approve");
    let dir = path.join("config");
    let mut server = Server::new(&path);
    server.state.lock().unwrap().profile["gpus"]["gpu"]["power_cap"] = json!(456);
    let before = config::load(&dir).unwrap();
    server.run(&dir, Operation::Approve, false).unwrap();
    assert_eq!(config::load(&dir).unwrap(), before);
    server.run(&dir, Operation::Approve, true).unwrap();
    assert_eq!(
        config::load(&dir).unwrap().fingerprints["Gaming"],
        fingerprint_value(&server.state.lock().unwrap().profile).unwrap()
    );
    assert_eq!(server.state.lock().unwrap().writes, 0);
    assert_eq!(server.state.lock().unwrap().holds, 0);
    assert!(rule_store::load().unwrap().is_none());

    let path = state(root, "approve");
    let dir = path.join("config");
    let mut server = Server::new(&path);
    let name = "Games • GPU 2";
    let mut original = profile();
    original["gpus"] = json!({
        "0000:03:00.0":{"power_cap":123},
        "0000:0b:00.0":{"power_cap":215,"fan_control":{"enabled":true}}
    });
    {
        let mut fake = server.state.lock().unwrap();
        fake.name = name.into();
        fake.profile = original.clone();
        fake.version = "0.11.0".into();
    }
    let mut settings = config::load(&dir).unwrap();
    settings.mappings.as_mut().unwrap().game = name.into();
    settings.fingerprints.clear();
    settings
        .fingerprints
        .insert(name.into(), fingerprint_value(&original).unwrap());
    config::save(&dir, &settings).unwrap();
    server.run(&dir, Operation::Exclusive, true).unwrap();
    let pending_path = path.join("state/slactlib/exclusive/pending.json");
    let pending_bytes = fs::read(&pending_path).unwrap();
    let pending = rule_store::load().unwrap().unwrap();
    let before = config::load(&dir).unwrap();
    let anchor = serde_json::to_value(before.exclusive_approval.as_ref().unwrap()).unwrap()
        ["pending_hash"]
        .clone();
    assert_eq!(anchor.as_str().unwrap().len(), 64);

    // An external edit changes multiple GPUs while the native rule is disabled.
    {
        let mut fake = server.state.lock().unwrap();
        fake.profile["gpus"]["0000:03:00.0"]["power_cap"] = json!(150);
        fake.profile["gpus"]["0000:0b:00.0"]["power_cap"] = json!(240);
    }
    let changed = server.state.lock().unwrap().profile.clone();
    execute(&mut server.client, &dir, Operation::Approve, false, |_| {
        panic!("preview confirmed")
    })
    .unwrap();
    assert_eq!(config::load(&dir).unwrap(), before);
    assert_eq!(fs::read(&pending_path).unwrap(), pending_bytes);
    assert!(execute(
        &mut server.client,
        &dir,
        Operation::Approve,
        true,
        |_| anyhow::bail!("cancelled")
    )
    .is_err());
    assert_eq!(config::load(&dir).unwrap(), before);

    server.state.lock().unwrap().version = "unknown".into();
    assert!(server.run(&dir, Operation::Approve, true).is_err());
    server.state.lock().unwrap().version = "0.11.0".into();
    server.state.lock().unwrap().missing_hooks = true;
    assert!(server.run(&dir, Operation::Approve, true).is_err());
    server.state.lock().unwrap().missing_hooks = false;
    server.state.lock().unwrap().hooks = json!({"activated":"hook"});
    assert!(server.run(&dir, Operation::Approve, true).is_err());
    server.state.lock().unwrap().hooks = json!({});
    let shared = server.state.clone();
    assert!(
        execute(&mut server.client, &dir, Operation::Approve, true, |_| {
            shared.lock().unwrap().profile["gpus"]["0000:03:00.0"]["power_cap"] = json!(151);
            Ok(())
        })
        .is_err()
    );
    server.state.lock().unwrap().profile = changed.clone();
    assert_eq!(config::load(&dir).unwrap(), before);
    assert_eq!(server.state.lock().unwrap().writes, 1);

    server.run(&dir, Operation::Approve, true).unwrap();
    let approved = config::load(&dir).unwrap();
    assert_eq!(
        approved.fingerprints[name],
        fingerprint_value(&changed).unwrap()
    );
    let mut reconstructed = changed.clone();
    reconstructed["rule"] = rule();
    assert_eq!(
        approved.exclusive_approval.as_ref().unwrap().original_hash,
        fingerprint_value(&reconstructed).unwrap()
    );
    assert_eq!(
        serde_json::to_value(approved.exclusive_approval.as_ref().unwrap()).unwrap()
            ["pending_hash"],
        anchor
    );
    assert_eq!(fs::read(&pending_path).unwrap(), pending_bytes);
    assert_eq!(server.state.lock().unwrap().profile, changed);
    assert_eq!(server.state.lock().unwrap().writes, 1);
    assert_eq!(server.state.lock().unwrap().holds, 0);

    // A valid storage checksum cannot replace the independent prior anchor.
    let mut forged = pending.clone();
    forged.disabled_hash = fingerprint_value(&changed).unwrap();
    assert_ne!(forged.disabled_hash, pending.disabled_hash);
    rule_store::clear(&pending).unwrap();
    rule_store::save(&forged).unwrap();
    assert!(server.run(&dir, Operation::Approve, true).is_err());
    assert!(server.run(&dir, Operation::Restore, true).is_err());
    assert_eq!(config::load(&dir).unwrap(), approved);
    assert_eq!(server.state.lock().unwrap().writes, 1);
    rule_store::clear(&forged).unwrap();
    rule_store::save(&pending).unwrap();

    server.run(&dir, Operation::Restore, true).unwrap();
    let mut restored = changed;
    restored["rule"] = rule();
    assert_eq!(server.state.lock().unwrap().profile, restored);
    assert_eq!(server.state.lock().unwrap().writes, 2);
    assert_eq!(
        config::load(&dir).unwrap().fingerprints[name],
        fingerprint_value(&restored).unwrap()
    );
    assert!(config::load(&dir).unwrap().exclusive_approval.is_none());
    assert!(rule_store::load().unwrap().is_none());

    // Interrupted cleanup after restoring an updated GPU profile.
    rule_store::save(&pending).unwrap();
    server.run(&dir, Operation::Restore, true).unwrap();
    assert!(rule_store::load().unwrap().is_none());
    assert_eq!(server.state.lock().unwrap().writes, 2);

    for changed in [false, true] {
        let path = state(
            root,
            if changed {
                "legacy-changed"
            } else {
                "legacy-valid"
            },
        );
        let dir = path.join("config");
        let mut server = Server::new(&path);
        server.run(&dir, Operation::Exclusive, true).unwrap();
        let config_path = dir.join("config.json");
        let mut legacy: Value = serde_json::from_slice(&fs::read(&config_path).unwrap()).unwrap();
        legacy["exclusive_approval"]
            .as_object_mut()
            .unwrap()
            .remove("pending_hash");
        fs::write(&config_path, serde_json::to_vec(&legacy).unwrap()).unwrap();
        if changed {
            server.state.lock().unwrap().profile["gpus"]["gpu"]["power_cap"] = json!(456);
        }
        let pending = fs::read(path.join("state/slactlib/exclusive/pending.json")).unwrap();
        let result = server.run(&dir, Operation::Approve, true);
        assert_eq!(result.is_ok(), !changed);
        assert_eq!(server.state.lock().unwrap().writes, 1);
        assert_eq!(
            fs::read(path.join("state/slactlib/exclusive/pending.json")).unwrap(),
            pending
        );
        if !changed {
            let approval =
                serde_json::to_value(config::load(&dir).unwrap().exclusive_approval.unwrap())
                    .unwrap();
            assert_eq!(approval["pending_hash"].as_str().unwrap().len(), 64);
            server.run(&dir, Operation::Restore, true).unwrap();
        }
    }
}

#[test]
fn compatible_version_requires_complete_schema() {
    let _state_lock = STATE_LOCK.lock().unwrap();
    let root =
        std::env::temp_dir().join(format!("slact-version-test-{}", slactlib::backup::nonce()));
    fs::create_dir(&root).unwrap();
    fs::set_permissions(&root, fs::Permissions::from_mode(0o700)).unwrap();
    let path = state(&root, "version");
    let dir = path.join("config");
    let mut server = Server::new(&path);
    server.state.lock().unwrap().version = "0.11.0".into();
    server.run(&dir, Operation::Exclusive, false).unwrap();
    server.state.lock().unwrap().missing_hooks = true;
    assert!(server.run(&dir, Operation::Exclusive, false).is_err());
    server.state.lock().unwrap().missing_hooks = false;
    server.state.lock().unwrap().version = "unknown".into();
    assert!(server.run(&dir, Operation::Exclusive, false).is_err());
    assert_eq!(server.state.lock().unwrap().writes, 0);
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn help_and_invalid_arguments_do_not_connect() {
    gaming::run(&["--help".into()]).unwrap();
    assert!(gaming::run(&["status".into(), "--apply".into()]).is_err());
}
