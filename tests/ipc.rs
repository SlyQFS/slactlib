use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use slactlib::{
    config::Settings,
    ipc::{Client, Session},
    setup,
};
use std::{
    io::{BufRead, BufReader, Write},
    os::unix::net::UnixListener,
    path::PathBuf,
    sync::atomic::{AtomicUsize, Ordering},
    thread::{self, JoinHandle},
};

static NEXT: AtomicUsize = AtomicUsize::new(0);

type Step = (&'static str, Value, Value);

fn fake(steps: Vec<Step>) -> (Client, JoinHandle<()>, PathBuf) {
    let path = std::env::temp_dir().join(format!(
        "lact-t001-{}-{}-{}.sock",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos(),
        NEXT.fetch_add(1, Ordering::Relaxed)
    ));
    let listener = UnixListener::bind(&path).unwrap();
    let handle = thread::spawn(move || {
        let (stream, _) = listener.accept().unwrap();
        let mut io = BufReader::new(stream);
        for (command, args, reply) in steps {
            let mut line = String::new();
            assert!(io.read_line(&mut line).unwrap() > 0);
            let request: Value = serde_json::from_str(&line).unwrap();
            assert_eq!(request["command"], command);
            assert_eq!(request["args"], args);
            writeln!(io.get_mut(), "{}", reply).unwrap();
        }
        let mut extra = String::new();
        assert_eq!(
            io.read_line(&mut extra).unwrap(),
            0,
            "unexpected IPC request"
        );
    });
    let client = Client::connect(&path).unwrap();
    (client, handle, path)
}
fn ok(data: Value) -> Value {
    json!({"status":"ok","data":data})
}
fn list(auto: bool, current: Option<&str>) -> Value {
    ok(
        json!({"profiles":{"GAME":null,"DESKTOP":null},"auto_switch":auto,"current_profile":current}),
    )
}
fn listing(auto: bool, current: Option<&str>) -> Step {
    (
        "list_profiles",
        json!({"include_state":false}),
        list(auto, current),
    )
}
fn profile() -> Value {
    json!({"gpus":{},"rule":null,"hooks":{}})
}
fn hash() -> String {
    format!(
        "{:x}",
        Sha256::digest(serde_json::to_vec(&profile()).unwrap())
    )
}
fn finish(client: Client, handle: JoinHandle<()>, path: PathBuf) {
    drop(client);
    handle.join().unwrap();
    std::fs::remove_file(path).unwrap();
}

#[test]
fn own_cookie_only_and_restoration() {
    let (mut client, handle, path) = fake(vec![
        listing(true, Some("DESKTOP")),
        ("get_profile", json!({"name":"GAME"}), ok(profile())),
        ("hold_profile", json!({"name":"GAME"}), ok(json!(42))),
        listing(false, Some("GAME")),
        ("get_profile", json!({"name":"GAME"}), ok(profile())),
        listing(false, Some("GAME")),
        ("get_profile", json!({"name":"GAME"}), ok(profile())),
        ("release_profile", json!({"cookie":42}), ok(Value::Null)),
        listing(true, Some("DESKTOP")),
    ]);
    {
        let mut session = Session::acquire(&mut client, "GAME", &hash()).unwrap();
        session.check().unwrap();
        session.release().unwrap();
        session.release().unwrap();
    }
    finish(client, handle, path);
}

#[test]
fn conflict_releases_only_own_cookie_and_stops() {
    let (mut client, handle, path) = fake(vec![
        listing(true, Some("DESKTOP")),
        ("get_profile", json!({"name":"GAME"}), ok(profile())),
        ("hold_profile", json!({"name":"GAME"}), ok(json!(7))),
        listing(false, Some("GAME")),
        ("get_profile", json!({"name":"GAME"}), ok(profile())),
        listing(false, Some("FOREIGN")),
        ("release_profile", json!({"cookie":7}), ok(Value::Null)),
        listing(false, Some("FOREIGN")),
    ]);
    {
        let mut session = Session::acquire(&mut client, "GAME", &hash()).unwrap();
        assert!(session.check().is_err());
        assert!(session.release().is_err());
    }
    finish(client, handle, path);
}

#[test]
fn activation_error_is_uncertain_and_never_guesses_cookie() {
    let (mut client, handle, path) = fake(vec![
        listing(true, Some("DESKTOP")),
        ("get_profile", json!({"name":"GAME"}), ok(profile())),
        (
            "hold_profile",
            json!({"name":"GAME"}),
            json!({"status":"error","data":"failed"}),
        ),
    ]);
    let error = Session::acquire(&mut client, "GAME", &hash())
        .err()
        .unwrap()
        .to_string();
    assert!(error.contains("мог изменить"));
    finish(client, handle, path);
}

#[test]
fn changed_profile_refused_before_hold() {
    let (mut client, handle, path) = fake(vec![
        listing(true, Some("DESKTOP")),
        ("get_profile", json!({"name":"GAME"}), ok(profile())),
    ]);
    assert!(Session::acquire(&mut client, "GAME", "old").is_err());
    finish(client, handle, path);
}

#[test]
fn partial_create_reports_completed_and_requires_new_consent() {
    let (mut client, handle, path) = fake(vec![
        (
            "list_profiles",
            json!({"include_state":false}),
            ok(json!({"profiles":{},"auto_switch":true,"current_profile":null})),
        ),
        (
            "create_profile",
            json!({"name":"DESKTOP","base":"empty"}),
            ok(Value::Null),
        ),
        ("get_profile", json!({"name":"DESKTOP"}), ok(profile())),
        (
            "list_profiles",
            json!({"include_state":false}),
            ok(json!({"profiles":{"DESKTOP":null},"auto_switch":true,"current_profile":null})),
        ),
        (
            "create_profile",
            json!({"name":"GAME","base":"empty"}),
            json!({"status":"error"}),
        ),
    ]);
    let plan = vec![
        setup::Item {
            name: "DESKTOP".into(),
            existing: None,
            consent: false,
        },
        setup::Item {
            name: "GAME".into(),
            existing: None,
            consent: false,
        },
    ];
    let mut settings = Settings::default();
    let err = setup::apply(&mut client, &plan, None, &mut settings).unwrap_err();
    assert!(format!("{err:#}").contains("DESKTOP"));
    assert!(settings.fingerprints.is_empty());
    let existing = vec![setup::Item {
        name: "DESKTOP".into(),
        existing: Some(hash()),
        consent: false,
    }];
    assert!(setup::apply(&mut client, &existing, None, &mut settings).is_err());
    finish(client, handle, path);
}

#[test]
fn default_baseline_is_rechecked_before_each_create() {
    let listing = |names: Value| {
        (
            "list_profiles",
            json!({"include_state":false}),
            ok(json!({"profiles":names,"auto_switch":true,"current_profile":null})),
        )
    };
    let (mut client, handle, path) = fake(vec![
        listing(json!({})),
        ("get_profile", json!({"name":null}), ok(profile())),
        (
            "create_profile",
            json!({"name":"DESKTOP","base":"default"}),
            ok(Value::Null),
        ),
        ("get_profile", json!({"name":"DESKTOP"}), ok(profile())),
        ("get_profile", json!({"name":null}), ok(profile())),
        listing(json!({"DESKTOP":null})),
        (
            "get_profile",
            json!({"name":null}),
            ok(json!({"gpus":{"gpu0":{"power_cap":121}}})),
        ),
    ]);
    let plan = ["DESKTOP", "GAME"].map(|name| setup::Item {
        name: name.into(),
        existing: None,
        consent: false,
    });
    let mut settings = Settings::default();
    let err = setup::apply(&mut client, &plan, Some(&hash()), &mut settings).unwrap_err();
    assert!(format!("{err:#}").contains("DESKTOP"));
    assert!(settings.fingerprints.is_empty());
    finish(client, handle, path);
}

#[test]
fn default_baseline_change_during_create_is_rejected() {
    let (mut client, handle, path) = fake(vec![
        (
            "list_profiles",
            json!({"include_state":false}),
            ok(json!({
                "profiles":{}, "auto_switch":true, "current_profile":null
            })),
        ),
        ("get_profile", json!({"name":null}), ok(profile())),
        (
            "create_profile",
            json!({"name":"GAME","base":"default"}),
            ok(Value::Null),
        ),
        ("get_profile", json!({"name":"GAME"}), ok(profile())),
        (
            "get_profile",
            json!({"name":null}),
            ok(json!({"gpus":{"gpu0":{"power_cap":121}}})),
        ),
    ]);
    let plan = [setup::Item {
        name: "GAME".into(),
        existing: None,
        consent: false,
    }];
    let mut settings = Settings::default();
    assert!(setup::apply(&mut client, &plan, Some(&hash()), &mut settings).is_err());
    assert!(settings.fingerprints.is_empty());
    finish(client, handle, path);
}

#[test]
fn default_create_accepts_matching_gpu_data() {
    let baseline = json!({"gpus":{"gpu0":{"power_cap":120}},"rule":null,"hooks":{}});
    let (mut client, handle, path) = fake(vec![
        (
            "list_profiles",
            json!({"include_state":false}),
            ok(json!({
                "profiles":{}, "auto_switch":true, "current_profile":null
            })),
        ),
        ("get_profile", json!({"name":null}), ok(baseline.clone())),
        (
            "create_profile",
            json!({"name":"GAME","base":"default"}),
            ok(Value::Null),
        ),
        ("get_profile", json!({"name":"GAME"}), ok(baseline.clone())),
        ("get_profile", json!({"name":null}), ok(baseline.clone())),
    ]);
    let plan = [setup::Item {
        name: "GAME".into(),
        existing: None,
        consent: false,
    }];
    let mut settings = Settings::default();
    let hash = slactlib::ipc::fingerprint_value(&baseline).unwrap();
    setup::apply(&mut client, &plan, Some(&hash), &mut settings).unwrap();
    assert_eq!(settings.fingerprints.get("GAME"), Some(&hash));
    finish(client, handle, path);
}

#[test]
fn failed_release_is_not_retried_or_guessed() {
    let (mut client, handle, path) = fake(vec![
        listing(true, Some("DESKTOP")),
        ("get_profile", json!({"name":"GAME"}), ok(profile())),
        ("hold_profile", json!({"name":"GAME"}), ok(json!(19))),
        listing(false, Some("GAME")),
        ("get_profile", json!({"name":"GAME"}), ok(profile())),
        (
            "release_profile",
            json!({"cookie":19}),
            json!({"status":"error"}),
        ),
    ]);
    {
        let mut session = Session::acquire(&mut client, "GAME", &hash()).unwrap();
        assert!(session.release().is_err());
    }
    finish(client, handle, path);
}

#[test]
fn existing_profile_requires_consent_and_unchanged_fingerprint() {
    let (mut client, handle, path) = fake(vec![
        listing(true, Some("DESKTOP")),
        ("get_profile", json!({"name":"GAME"}), ok(profile())),
    ]);
    let mut settings = Settings::default();
    let mut plan = vec![setup::Item {
        name: "GAME".into(),
        existing: Some(hash()),
        consent: false,
    }];
    assert!(setup::apply(&mut client, &plan, None, &mut settings).is_err());
    plan[0].consent = true;
    setup::apply(&mut client, &plan, None, &mut settings).unwrap();
    assert_eq!(settings.fingerprints.get("GAME"), Some(&hash()));
    finish(client, handle, path);
}

#[test]
fn failed_post_hold_check_releases_only_returned_cookie() {
    let (mut client, handle, path) = fake(vec![
        listing(true, Some("DESKTOP")),
        ("get_profile", json!({"name":"GAME"}), ok(profile())),
        ("hold_profile", json!({"name":"GAME"}), ok(json!(31))),
        listing(false, Some("OTHER")),
        ("release_profile", json!({"cookie":31}), ok(Value::Null)),
        listing(true, Some("DESKTOP")),
    ]);
    assert!(Session::acquire(&mut client, "GAME", &hash()).is_err());
    finish(client, handle, path);
}

#[test]
fn transition_requires_verified_release_before_next_hold() {
    let (mut client, handle, path) = fake(vec![
        listing(true, Some("DESKTOP")),
        ("get_profile", json!({"name":"GAME"}), ok(profile())),
        ("hold_profile", json!({"name":"GAME"}), ok(json!(32))),
        listing(false, Some("GAME")),
        ("get_profile", json!({"name":"GAME"}), ok(profile())),
        ("release_profile", json!({"cookie":32}), ok(Value::Null)),
        listing(false, Some("OTHER")),
    ]);
    let mut session = Session::acquire(&mut client, "GAME", &hash()).unwrap();
    assert!(session.release().is_err());
    drop(session);
    finish(client, handle, path);
}

#[test]
fn malformed_hold_reply_never_guesses_cookie() {
    let (mut client, handle, path) = fake(vec![
        listing(true, Some("DESKTOP")),
        ("get_profile", json!({"name":"GAME"}), ok(profile())),
        ("hold_profile", json!({"name":"GAME"}), ok(json!("unknown"))),
    ]);
    let error = Session::acquire(&mut client, "GAME", &hash())
        .err()
        .unwrap();
    assert!(error.to_string().contains("мог изменить"));
    finish(client, handle, path);
}

#[test]
fn failed_hold_can_leave_auto_switch_disabled() {
    let (mut client, handle, path) = fake(vec![
        listing(true, Some("DESKTOP")),
        ("get_profile", json!({"name":"GAME"}), ok(profile())),
        (
            "hold_profile",
            json!({"name":"GAME"}),
            json!({"status":"error","data":"activation failed after disabling watcher"}),
        ),
        listing(false, Some("DESKTOP")),
    ]);
    assert!(Session::acquire(&mut client, "GAME", &hash()).is_err());
    assert!(!client.profiles().unwrap().auto_switch);
    finish(client, handle, path);
}

#[test]
fn transition_releases_and_verifies_before_next_hold() {
    let (mut client, handle, path) = fake(vec![
        listing(true, Some("DESKTOP")),
        ("get_profile", json!({"name":"GAME"}), ok(profile())),
        ("hold_profile", json!({"name":"GAME"}), ok(json!(33))),
        listing(false, Some("GAME")),
        ("get_profile", json!({"name":"GAME"}), ok(profile())),
        ("release_profile", json!({"cookie":33}), ok(Value::Null)),
        listing(true, Some("DESKTOP")),
        listing(true, Some("DESKTOP")),
        ("get_profile", json!({"name":"DESKTOP"}), ok(profile())),
        ("hold_profile", json!({"name":"DESKTOP"}), ok(json!(34))),
        listing(false, Some("DESKTOP")),
        ("get_profile", json!({"name":"DESKTOP"}), ok(profile())),
        ("release_profile", json!({"cookie":34}), ok(Value::Null)),
        listing(true, Some("DESKTOP")),
    ]);
    Session::acquire(&mut client, "GAME", &hash())
        .unwrap()
        .release()
        .unwrap();
    Session::acquire(&mut client, "DESKTOP", &hash())
        .unwrap()
        .release()
        .unwrap();
    finish(client, handle, path);
}

#[test]
fn version_query_uses_a_unit_request() {
    let (mut client, handle, path) = fake(vec![(
        "system_info",
        Value::Null,
        ok(serde_json::json!({"version":"0.10.1"})),
    )]);
    let result = client.version();
    drop(client);
    let joined = handle.join();
    std::fs::remove_file(path).unwrap();
    assert!(joined.is_ok());
    assert_eq!(result.unwrap(), "0.10.1");
}

#[test]
fn follow_release_accepts_native_reevaluation_but_only_our_cookie() {
    let listing = |auto, current| {
        (
            "list_profiles",
            json!({"include_state":false}),
            ok(
                json!({"profiles":{"Desktop":null,"Gaming":null,"Rendering":null},
            "auto_switch":auto,"current_profile":current}),
            ),
        )
    };
    let (mut client, handle, path) = fake(vec![
        listing(true, Some("Desktop")),
        ("get_profile", json!({"name":"Gaming"}), ok(profile())),
        ("hold_profile", json!({"name":"Gaming"}), ok(json!(19))),
        listing(false, Some("Gaming")),
        ("get_profile", json!({"name":"Gaming"}), ok(profile())),
        ("release_profile", json!({"cookie":19}), ok(Value::Null)),
        listing(true, Some("Rendering")),
    ]);
    let mut session = Session::acquire_follow(&mut client, "Gaming", &hash()).unwrap();
    session.release().unwrap();
    drop(session);
    finish(client, handle, path);
}

#[test]
fn follow_never_takes_over_manual_or_foreign_hold() {
    let (mut client, handle, path) = fake(vec![listing(false, Some("AI"))]);
    assert!(Session::acquire_follow(&mut client, "Gaming", &hash()).is_err());
    finish(client, handle, path);
}
