use super::{Backend, Base, Review};
use serde_json::Value;
use slactlib::{
    backup::{self, Store},
    config::{self, Lock, Settings},
    ipc::{self, Client},
    process, setup,
};
use std::cell::RefCell;
use std::collections::BTreeSet;
use std::path::PathBuf;

pub struct Live {
    client: Client,
    socket: PathBuf,
    dir: PathBuf,
    initial: Settings,
    last_backup: Option<String>,
    #[cfg(test)]
    state_home: Option<PathBuf>,
}
fn processes() -> Result<Vec<String>, String> {
    process::scan()
        .map(|items| {
            items
                .into_iter()
                .filter(|p| p.executable.is_some())
                .map(|p| p.name)
                .collect::<std::collections::BTreeSet<_>>()
                .into_iter()
                .collect()
        })
        .map_err(|_| "Cannot read the process list. Check access to /proc and retry.".into())
}
impl Live {
    pub fn open() -> anyhow::Result<(Self, Settings, Vec<String>, bool)> {
        let dir = config::directory()
            .map_err(|_| anyhow::anyhow!("Cannot locate the configuration directory"))?;
        let settings = config::load(&dir)
            .map_err(|_| anyhow::anyhow!("Cannot read the saved configuration"))?;
        let socket = ipc::socket_path();
        let mut client = Client::connect(&socket).map_err(|_| {
            anyhow::anyhow!("Cannot connect to LACT. Check that the daemon is running.")
        })?;
        let empty = client.version().is_ok_and(|v| ipc::supports_empty(&v));
        let processes = processes().map_err(anyhow::Error::msg)?;
        Ok((
            Self {
                client,
                socket,
                dir,
                initial: settings.clone(),
                last_backup: None,
                #[cfg(test)]
                state_home: None,
            },
            settings,
            processes,
            empty,
        ))
    }
    fn partial_error(&mut self, review: &Review) -> String {
        match self
            .client
            .profiles()
            .or_else(|_| Client::connect(&self.socket)?.profiles())
        {
            Ok(state) => {
                format!(
                    "Apply did not finish. {}. Return to Home and review again.",
                    review
                        .items
                        .iter()
                        .map(|item| format!(
                            "{}: {}",
                            item.name,
                            if state.profiles.contains_key(&item.name) {
                                "present"
                            } else {
                                "missing"
                            }
                        ))
                        .collect::<Vec<_>>()
                        .join(", ")
                )
            }
            Err(_) => {
                "Apply did not finish. LACT state is unknown; inspect it before reviewing again."
                    .into()
            }
        }
    }
    fn store(&self) -> anyhow::Result<Store> {
        #[cfg(test)]
        if let Some(path) = &self.state_home {
            return Store::open_at(path);
        }
        Store::open()
    }
    fn pending(&self) -> anyhow::Result<Option<crate::rule_store::SavedRule>> {
        #[cfg(test)]
        if let Some(path) = &self.state_home {
            return crate::rule_store::load_at(path);
        }
        crate::rule_store::load()
    }
}
impl Backend for Live {
    fn processes(&mut self) -> Result<Vec<String>, String> {
        processes()
    }
    fn profiles(&mut self) -> Result<ipc::Profiles, String> {
        self.client
            .profiles()
            .map_err(|_| "Cannot read LACT profiles. Check the connection and retry.".into())
    }
    fn diagnostics(&mut self, settings: &Settings) -> Result<Vec<String>, String> {
        slactlib::doctor::inspect(&mut self.client, settings)
            .map_err(|_| "LACT is unavailable. Check the daemon and retry.".into())
    }
    fn review(
        &mut self,
        settings: &Settings,
        creates: &BTreeSet<String>,
        base: Base,
    ) -> Result<Review, String> {
        let mut allowed = creates.clone();
        if settings.mappings.is_none() && settings.fingerprints.is_empty() {
            allowed.extend(
                setup::names(settings.work_enabled)
                    .into_iter()
                    .map(str::to_owned),
            );
        }
        let items = setup::preview_mapped(&mut self.client, settings, &allowed)
            .map_err(|e| format!("Cannot plan profiles: {e}"))?;
        let baseline = if base == Base::Default && items.iter().any(|i| i.existing.is_none()) {
            let value = self.client.profile(None).map_err(|_| {
                "Cannot read the LACT baseline. Default cannot be used safely.".to_owned()
            })?;
            Some(
                ipc::fingerprint_value(&value)
                    .map_err(|_| "Cannot verify the LACT baseline.".to_owned())?,
            )
        } else {
            None
        };
        let mut gpu = Vec::new();
        let mut risks = Vec::new();
        for item in &items {
            let value = if let Some(expected) = &item.existing {
                match self.client.profile(Some(&item.name)) {
                    Ok(profile) => {
                        if ipc::fingerprint_value(&profile).ok().as_ref() != Some(expected) {
                            return Err("A profile changed while reading it. Review again.".into());
                        }
                        profile.get("gpus").filter(|v| v.is_object()).cloned()
                    }
                    Err(_) => return Err("Cannot verify a selected profile. Review again.".into()),
                }
            } else {
                None
            };
            gpu.push(value);
            let risk = if item.existing.is_some() {
                let profile = self
                    .client
                    .profile(Some(&item.name))
                    .map_err(|_| "Cannot read profile risks.".to_owned())?;
                if ipc::fingerprint_value(&profile).ok().as_ref() != item.existing.as_ref() {
                    return Err("A profile changed while reading it. Review again.".into());
                }
                slactlib::doctor::risks(&profile)
            } else {
                (false, false)
            };
            risks.push(risk);
        }
        Ok(Review {
            items,
            gpu,
            baseline,
            risks,
        })
    }
    fn apply(
        &mut self,
        review: &Review,
        base: Base,
        settings: &mut Settings,
    ) -> Result<(), String> {
        let _lock = Lock::acquire(&self.dir)
            .map_err(|_| "Cannot acquire the setup lock; stop the watcher first.".to_owned())?;
        let current = config::load(&self.dir)
            .map_err(|_| "Cannot reread local settings. Reopen the wizard.".to_owned())?;
        if current != self.initial {
            return Err("Local settings changed. Reopen the wizard and review again.".into());
        }
        // A crash may leave a pending rule before the new approval was saved,
        // or after the original profile was restored. Never let setup replace
        // the only remaining original approval in either case.
        let pending = self.pending().map_err(|_| {
            "Pending rule is invalid or unreadable. Review gaming restore before applying setup."
                .to_owned()
        })?;
        let binding_ok = match (&pending, &current.exclusive_approval) {
            (None, None) => true,
            (Some(record), Some(approval)) if record.profile == approval.profile => {
                let profile = self.client.profile(Some(&approval.profile)).map_err(|_| {
                    "Cannot verify exclusive profile. Review gaming restore.".to_owned()
                })?;
                if !profile.is_object() || profile.get("rule").is_some_and(|r| !r.is_null()) {
                    false
                } else {
                    let disabled = ipc::fingerprint_value(&profile);
                    let original = ipc::fingerprint_value(&crate::rule_store::with_rule(
                        &profile,
                        &record.rule,
                    ));
                    match (disabled, original) {
                        (Ok(disabled), Ok(original)) => crate::rule_store::approval_matches(
                            record,
                            approval,
                            &disabled,
                            &original,
                            current.fingerprints.get(&approval.profile),
                        )
                        .unwrap_or(false),
                        _ => false,
                    }
                }
            }
            _ => false,
        };
        if !binding_ok {
            return Err(
                "Pending rule and local approval do not match. Review gaming restore before applying setup."
                    .into(),
            );
        }
        if settings.exclusive_approval != current.exclusive_approval {
            return Err("Exclusive approval changed. Restore the native rule first.".into());
        }
        if let Some(approval) = &current.exclusive_approval {
            let active = current.fingerprints.get(&approval.profile);
            if settings.validate_mappings().is_err()
                || settings.fingerprints.get(&approval.profile) != active
                || !review
                    .items
                    .iter()
                    .any(|item| item.name == approval.profile && item.existing.as_ref() == active)
            {
                return Err("The exclusive profile changed. Restore it before changing its mapping or approval.".into());
            }
        }
        if let Some(expected) = &review.baseline {
            let current = self
                .client
                .profile(None)
                .and_then(|v| ipc::fingerprint_value(&v))
                .map_err(|_| "Cannot recheck the LACT baseline. Review again.".to_owned())?;
            if &current != expected {
                return Err("The LACT baseline changed. Review and consent again.".into());
            }
        }
        if base == Base::Default
            && review.items.iter().any(|i| i.existing.is_none())
            && review.baseline.is_none()
        {
            return Err("The reviewed LACT baseline is missing. Review again.".into());
        }
        if *settings == self.initial
            && review.items.iter().all(|i| {
                i.existing
                    .as_ref()
                    .is_some_and(|hash| settings.fingerprints.get(&i.name) == Some(hash))
            })
        {
            for item in &review.items {
                if self.client.fingerprint(&item.name).ok().as_ref() != item.existing.as_ref() {
                    return Err("A profile changed. Review again.".into());
                }
            }
            self.last_backup = None;
            return Ok(());
        }
        self.last_backup = None;
        let before = backup::capture(&mut self.client, &self.dir)
            .map_err(|_| "Cannot read the before state. Apply was blocked.".to_owned())?;
        let store = self
            .store()
            .map_err(|_| "Cannot open private backup storage. Apply was blocked.".to_owned())?;
        let expected = backup::Rules::from(&*settings);
        let expected_profiles = RefCell::new(None);
        let observed_profiles = RefCell::new(None);
        let result = backup::transaction_checked(
            &store,
            self,
            before,
            |live| {
                if let Err(error) = setup::apply(
                    &mut live.client,
                    &review.items,
                    if base == Base::Default {
                        review.baseline.as_deref()
                    } else {
                        None
                    },
                    settings,
                ) {
                    return Err(format!("{error:#}. {}", live.partial_error(review)));
                }
                if let Some(approval) = &live.initial.exclusive_approval {
                    if settings.exclusive_approval.as_ref() != Some(approval)
                        || settings.fingerprints.get(&approval.profile)
                            != live.initial.fingerprints.get(&approval.profile)
                    {
                        return Err(
                            "Exclusive approval changed during review. Reopen the wizard.".into(),
                        );
                    }
                }
                *expected_profiles.borrow_mut() = Some(settings.fingerprints.clone());
                config::save(&live.dir, settings).map_err(|_| {
                "Profiles were prepared, but the configuration could not be saved. Inspect LACT and review again.".to_owned()
            })?;
                let saved = config::load(&live.dir)
                    .map_err(|_| "Cannot verify saved settings.".to_owned())?;
                if backup::Rules::from(&saved) != expected
                    || saved.fingerprints != settings.fingerprints
                {
                    return Err("Saved settings changed during Apply. Review again.".into());
                }
                for item in &review.items {
                    let current = live.client.fingerprint(&item.name).map_err(|_| {
                        "Cannot verify the applied profile. Review again.".to_owned()
                    })?;
                    if saved.fingerprints.get(&item.name) != Some(&current) {
                        return Err("A profile changed during Apply. Review again.".into());
                    }
                }
                Ok(())
            },
            |live| {
                let observed = match backup::capture_with_fingerprints(&mut live.client, &live.dir)
                {
                    Ok(snapshot) => snapshot,
                    Err(_) => {
                        let mut fresh = Client::connect(&live.socket)?;
                        backup::capture_with_fingerprints(&mut fresh, &live.dir)?
                    }
                };
                *observed_profiles.borrow_mut() = Some(observed.fingerprints);
                Ok(observed.snapshot)
            },
            |observed| {
                observed.rules == expected
                    && expected_profiles.borrow().as_ref().is_some_and(|expected| {
                        observed_profiles.borrow().as_ref().is_some_and(|actual| {
                            expected
                                .iter()
                                .all(|(name, hash)| actual.get(name) == Some(hash))
                        })
                    })
            },
        );
        match result {
            Ok(((), id)) => {
                self.last_backup = Some(id);
                self.initial = settings.clone();
                Ok(())
            }
            Err(error) => Err(error),
        }
    }
    fn backup_id(&self) -> Option<&str> {
        self.last_backup.as_deref()
    }
}

pub struct Demo;
pub fn demo_data() -> (Settings, Vec<String>) {
    (
        Settings {
            games: vec!["game.exe".into()],
            work: vec!["code".into()],
            work_enabled: false,
            steam: true,
            mappings: Some(slactlib::config::ProfileMappings {
                desktop: slactlib::config::DesktopTarget::Follow,
                game: "Gaming".into(),
                work: Some("AI".into()),
            }),
            ..Settings::default()
        },
        ["blender", "code", "firefox", "game.exe", "lutris", "steam"]
            .map(str::to_owned)
            .to_vec(),
    )
}
impl Backend for Demo {
    fn processes(&mut self) -> Result<Vec<String>, String> {
        Ok(demo_data().1)
    }
    fn profiles(&mut self) -> Result<ipc::Profiles, String> {
        Ok(serde_json::from_value(serde_json::json!({
            "profiles":{"Desktop":null,"Gaming":null,"AI":{"example":true},"Rendering":null},
            "profile_hooks":{}, "current_profile":"Desktop", "auto_switch":true
        }))
        .expect("demo profiles"))
    }
    fn review(
        &mut self,
        settings: &Settings,
        _: &BTreeSet<String>,
        base: Base,
    ) -> Result<Review, String> {
        let items = setup::active_names(settings)
            .map_err(|e| e.to_string())?
            .into_iter()
            .map(|name| setup::Item {
                name: name.clone(),
                existing: matches!(name.as_str(), "Desktop" | "Gaming" | "AI" | "Rendering")
                    .then(|| "sample".into()),
                consent: false,
            })
            .collect::<Vec<_>>();
        let gpu: Vec<Option<Value>> = items
            .iter()
            .map(|i| i.existing.as_ref().map(|_| serde_json::json!({})))
            .collect();
        let risks = items.iter().map(|i| (i.name == "AI", false)).collect();
        Ok(Review {
            items,
            gpu,
            baseline: (base == Base::Default).then(|| "sample".into()),
            risks,
        })
    }
    fn apply(&mut self, _: &Review, _: Base, _: &mut Settings) -> Result<(), String> {
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::{json, Value};
    use std::{
        collections::BTreeMap,
        io::{BufRead, BufReader, Write},
        os::unix::net::UnixListener,
        thread,
        time::{SystemTime, UNIX_EPOCH},
    };

    #[test]
    fn pending_without_approval_blocks_apply_before_any_ipc() {
        use slactlib::config::{DesktopTarget, ProfileMappings};
        use std::{fs, io::Cursor};
        for (fingerprint, corrupt) in [("a", false), ("b", false), ("a", true)] {
            let root = std::env::temp_dir().join(format!(
                "slactlib-pending-test-{}",
                slactlib::backup::nonce()
            ));
            fs::create_dir(&root).unwrap();
            let state = root.join("state");
            let dir = root.join("config");
            let settings = Settings {
                mappings: Some(ProfileMappings {
                    desktop: DesktopTarget::Follow,
                    game: "Gaming".into(),
                    work: None,
                }),
                fingerprints: [("Gaming".into(), fingerprint.repeat(64))].into(),
                ..Settings::default()
            };
            config::save(&dir, &settings).unwrap();
            let record = crate::rule_store::SavedRule {
                profile: "Gaming".into(),
                rule: json!({"type":"process","filter":{"name":"game","args":"private"}}),
                disabled_hash: "b".repeat(64),
            };
            crate::rule_store::save_in(&state, &record).unwrap();
            if corrupt {
                fs::write(state.join("slactlib/exclusive/pending.json"), b"invalid").unwrap();
            }
            let mut live = Live {
                client: Client::from_io(Cursor::new(Vec::<u8>::new())),
                socket: root.join("unused"),
                dir: dir.clone(),
                initial: settings.clone(),
                last_backup: None,
                state_home: Some(state),
            };
            let mut draft = settings.clone();
            draft.games.push("new-game".into());
            let review = Review {
                items: vec![],
                gpu: vec![],
                baseline: None,
                risks: vec![],
            };
            let error = live.apply(&review, Base::Empty, &mut draft).unwrap_err();
            assert!(error.contains("gaming restore"), "{error}");
            assert_eq!(config::load(&dir).unwrap(), settings);
            fs::remove_dir_all(root).unwrap();
        }
    }

    fn exercise(base: Base, change_baseline: bool, change_local: bool, change_after: bool) {
        let dir = std::env::temp_dir().join(format!(
            "slactlib-t004-{}-{}",
            std::process::id(),
            SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        std::fs::create_dir(&dir).unwrap();
        let path = dir.join("fake.sock");
        let listener = UnixListener::bind(&path).unwrap();
        let server = thread::spawn(move || {
            let (mut stream, _) = listener.accept().unwrap();
            let mut reader = BufReader::new(stream.try_clone().unwrap());
            let mut profiles = BTreeMap::from([(
                "DESKTOP".to_owned(),
                json!({"gpus":{"gpu0":{"power_cap":120}},"rule":null,"hooks":{}}),
            )]);
            let mut baseline_reads = 0;
            let mut creates = 0;
            loop {
                let mut line = String::new();
                if reader.read_line(&mut line).unwrap() == 0 {
                    break;
                }
                let request: Value = serde_json::from_str(&line).unwrap();
                let args = &request["args"];
                let data = match request["command"].as_str().unwrap() {
                    "list_profiles" => json!({
                        "profiles": profiles.keys().map(|n| (n.clone(), Value::Null)).collect::<BTreeMap<_,_>>(),
                        "current_profile":null, "auto_switch":true
                    }),
                    "get_profile" if args["name"].is_null() => {
                        baseline_reads += 1;
                        json!({"gpus":{"gpu0":{"power_cap": if change_baseline && baseline_reads > 1 {121} else {120}}}})
                    }
                    "get_profile" if change_after && creates > 0 && args["name"] == "DESKTOP" => {
                        json!({"gpus":{}, "rule":null, "hooks":{}})
                    }
                    "get_profile" => profiles
                        .get(args["name"].as_str().unwrap())
                        .unwrap()
                        .clone(),
                    "create_profile" => {
                        creates += 1;
                        assert!(args["base"] == "empty" || args["base"] == "default");
                        let name = args["name"].as_str().unwrap().to_owned();
                        assert!(!profiles.contains_key(&name));
                        profiles.insert(name, json!({"gpus":{},"rule":null,"hooks":{}}));
                        Value::Null
                    }
                    other => panic!("Unexpected IPC command: {other}"),
                };
                writeln!(stream, "{}", json!({"status":"ok","data":data})).unwrap();
            }
            creates
        });
        let mut live = Live {
            client: Client::connect(&path).unwrap(),
            socket: path,
            dir: dir.clone(),
            initial: config::load(&dir).unwrap(),
            last_backup: None,
            state_home: Some(dir.join("state")),
        };
        let mut settings = Settings {
            mappings: Some(slactlib::config::ProfileMappings {
                desktop: slactlib::config::DesktopTarget::Named("DESKTOP".into()),
                game: "GAME".into(),
                work: None,
            }),
            ..Settings::default()
        };
        let mut review = live
            .review(&settings, &["GAME".into()].into(), base)
            .unwrap();
        assert_eq!(review.gpu[0].as_ref().unwrap()["gpu0"]["power_cap"], 120);
        review.items[0].consent = true;
        if change_local {
            config::save(
                &dir,
                &Settings {
                    games: vec!["changed".into()],
                    ..Settings::default()
                },
            )
            .unwrap();
        }
        let result = live.apply(&review, base, &mut settings);
        if change_after {
            assert!(result.unwrap_err().contains("incomplete"));
            let store = Store::open_at(&dir.join("state")).unwrap();
            let id = store.list().unwrap().pop().unwrap();
            assert!(
                !store
                    .read(&id, slactlib::backup::Phase::After)
                    .unwrap()
                    .complete
            );
        } else if change_local {
            assert!(result.unwrap_err().contains("Local settings changed"));
        } else if change_baseline {
            assert!(result.unwrap_err().contains("baseline changed"));
            assert!(!dir.join("config.json").exists());
        } else {
            result.unwrap();
            assert!(dir.join("config.json").exists());
            assert_eq!(settings.fingerprints.len(), 2);
        }
        drop(live);
        assert_eq!(
            server.join().unwrap(),
            usize::from(!change_baseline && !change_local)
        );
        std::fs::remove_dir_all(dir).unwrap();
    }
    #[test]
    fn fake_ipc_creates_only_missing_profiles() {
        exercise(Base::Empty, false, false, false);
    }
    #[test]
    fn fake_ipc_rejects_changed_default_baseline() {
        exercise(Base::Default, true, false, false);
    }
    #[test]
    fn fake_ipc_rejects_changed_local_rules() {
        exercise(Base::Empty, false, true, false);
    }
    #[test]
    fn fake_ipc_detects_profile_changed_after_create() {
        exercise(Base::Empty, false, false, true);
    }
}

#[cfg(test)]
mod race_tests {
    use super::*;
    use serde_json::{json, Value};
    use slactlib::{
        backup::{Phase, Store},
        config::{DesktopTarget, ProfileMappings},
    };
    use std::{
        collections::BTreeMap,
        fs,
        io::{BufRead, BufReader, Write},
        os::unix::net::UnixListener,
        thread,
    };

    #[derive(Clone, Copy, PartialEq)]
    enum Race {
        BaselineAtCreate,
        ProfileAtFinalCapture,
    }

    fn exercise(race: Race) {
        let dir =
            std::env::temp_dir().join(format!("slactlib-t008-race-{}", slactlib::backup::nonce()));
        fs::create_dir(&dir).unwrap();
        let socket = dir.join("fake.sock");
        let listener = UnixListener::bind(&socket).unwrap();
        let config_path = dir.join("config.json");
        let server = thread::spawn(move || {
            let (mut stream, _) = listener.accept().unwrap();
            let mut reader = BufReader::new(stream.try_clone().unwrap());
            let mut profiles = BTreeMap::<String, Value>::new();
            let mut creates = 0;
            loop {
                let mut line = String::new();
                if reader.read_line(&mut line).unwrap() == 0 {
                    break;
                }
                let req: Value = serde_json::from_str(&line).unwrap();
                let args = &req["args"];
                let data = match req["command"].as_str().unwrap() {
                    "list_profiles" => {
                        if race == Race::ProfileAtFinalCapture && config_path.exists() {
                            profiles.get_mut("GAME").unwrap()["rule"] = json!({"changed":true});
                        }
                        json!({"profiles":profiles.keys().map(|n| (n.clone(), Value::Null)).collect::<BTreeMap<_,_>>(),"auto_switch":true,"current_profile":null})
                    }
                    "get_profile" if args["name"].is_null() => {
                        json!({"gpus":{"gpu0":{"power_cap":120}},"rule":null,"hooks":{}})
                    }
                    "get_profile" => profiles
                        .get(args["name"].as_str().unwrap())
                        .unwrap()
                        .clone(),
                    "create_profile" => {
                        creates += 1;
                        let gpu = if race == Race::BaselineAtCreate {
                            json!({"gpu0":{"power_cap":121}})
                        } else {
                            json!({})
                        };
                        profiles.insert(
                            args["name"].as_str().unwrap().into(),
                            json!({"gpus":gpu,"rule":null,"hooks":{}}),
                        );
                        Value::Null
                    }
                    cmd => panic!("unexpected command {cmd}"),
                };
                writeln!(stream, "{}", json!({"status":"ok","data":data})).unwrap();
            }
            creates
        });
        let mut live = Live {
            client: Client::connect(&socket).unwrap(),
            socket,
            dir: dir.clone(),
            initial: config::load(&dir).unwrap(),
            last_backup: None,
            state_home: Some(dir.join("state")),
        };
        let mut settings = Settings {
            mappings: Some(ProfileMappings {
                desktop: DesktopTarget::Follow,
                game: "GAME".into(),
                work: None,
            }),
            ..Settings::default()
        };
        let base = if race == Race::BaselineAtCreate {
            Base::Default
        } else {
            Base::Empty
        };
        let review = live
            .review(&settings, &["GAME".into()].into(), base)
            .unwrap();
        let result = live.apply(&review, base, &mut settings);
        assert!(result.is_err(), "race must not report success");
        if race == Race::BaselineAtCreate {
            assert!(settings.fingerprints.is_empty());
            assert!(!dir.join("config.json").exists());
        }
        let store = Store::open_at(&dir.join("state")).unwrap();
        let id = store.list().unwrap().pop().unwrap();
        assert!(!store.read(&id, Phase::After).unwrap().complete);
        drop(live);
        assert_eq!(server.join().unwrap(), 1);
        fs::remove_dir_all(dir).unwrap();
    }
    #[test]
    fn default_created_with_different_gpu_is_rejected() {
        exercise(Race::BaselineAtCreate);
    }
    #[test]
    fn final_capture_full_profile_change_is_incomplete() {
        exercise(Race::ProfileAtFinalCapture);
    }
}
