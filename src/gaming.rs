use crate::rule_store::{self, SavedRule};
use anyhow::{bail, Context, Result};
use serde_json::Value;
use slactlib::{
    config::{self, DesktopTarget, ExclusiveApproval, Lock, Settings},
    doctor::safe_name,
    ipc::{self, fingerprint_value, Client},
};
use std::{
    io::{self, BufRead, IsTerminal, Read, Write},
    path::Path,
};

const HELP: &str = "slactlib gaming status\nslactlib gaming approve [--apply]\nslactlib gaming exclusive [--apply]\nslactlib gaming restore [--apply]\nStop the watcher before applying. Review the native rule and confirm at the terminal.\nExclusive disables the native rule until restore, even if the watcher stops.";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Operation {
    Status,
    Approve,
    Exclusive,
    Restore,
}

pub struct Review {
    pub profile: String,
    pub current: Value,
    pub target: Value,
}

struct Live {
    profile: Value,
    rule: Value,
    hash: String,
}

fn no_hooks(value: &Value) -> bool {
    value.as_object().is_some_and(|hooks| {
        hooks
            .iter()
            .all(|(k, v)| matches!(k.as_str(), "activated" | "deactivated") && v.is_null())
    })
}

fn mapped_game(settings: &Settings, op: Operation) -> Result<&str> {
    settings.validate_mappings()?;
    let mappings = settings
        .mappings
        .as_ref()
        .context("Configure profile mappings first")?;
    if op != Operation::Approve && mappings.desktop != DesktopTarget::Follow {
        bail!("Gaming operations require Follow LACT for DESKTOP");
    }
    Ok(&mappings.game)
}

fn observe(client: &mut Client, name: &str) -> Result<Live> {
    if !ipc::valid_rule_version(&client.version()?) {
        bail!("Unknown LACT version format for rule operations");
    }
    let state = client.profiles()?;
    if !state.auto_switch {
        bail!("LACT auto mode is off; check for a manual mode or another hold");
    }
    let rule = state
        .profiles
        .get(name)
        .context("Mapped Gaming profile is missing")?;
    // A rule update can cause LACT to reevaluate native profiles. Hooks on
    // any profile could then execute, so require a complete, empty hook list.
    if state
        .profiles
        .keys()
        .any(|n| !state.profile_hooks.get(n).is_some_and(no_hooks))
        || state
            .profile_hooks
            .keys()
            .any(|n| !state.profiles.contains_key(n))
    {
        bail!("LACT hooks are present or the hook list is incomplete; review LACT manually");
    }
    let profile = client.profile(Some(name))?;
    if !profile.is_object()
        || profile.get("hooks").is_some_and(|h| !no_hooks(h))
        || !profile
            .get("gpus")
            .and_then(Value::as_object)
            .is_some_and(|g| g.values().all(Value::is_object))
    {
        bail!("Profile hooks or GPU data are not safe to change");
    }
    // ProfilesInfo contains Option<ProfileRule> (null when absent). Profile
    // skips None when serialized, so a missing rule there also means None.
    let profile_rule = profile.get("rule").cloned().unwrap_or(Value::Null);
    if &profile_rule != rule || (!rule.is_null() && !rule_store::validate_rule(rule, 0)) {
        bail!("Profile rule is incomplete or differs from list_profiles");
    }
    let hash = fingerprint_value(&profile)?;
    Ok(Live {
        profile,
        rule: profile_rule,
        hash,
    })
}

pub(crate) fn display_rule(rule: &Value) -> Value {
    fn redact(value: &mut Value) {
        match value {
            Value::Object(fields) => {
                for (key, field) in fields.iter_mut() {
                    if key == "args" && !field.is_null() {
                        *field = Value::String("[redacted]".into());
                    } else {
                        redact(field);
                    }
                }
            }
            Value::Array(items) => items.iter_mut().for_each(redact),
            _ => (),
        }
    }
    let mut displayed = rule.clone();
    redact(&mut displayed);
    displayed
}

fn show_review(review: &Review, op: Operation, apply: bool) {
    println!("Profile: {}", safe_name(&review.profile));
    println!(
        "Current native rule: {}",
        safe_name(&display_rule(&review.current).to_string())
    );
    println!(
        "Proposed native rule: {}",
        safe_name(&display_rule(&review.target).to_string())
    );
    if op == Operation::Exclusive {
        println!("Native rule stays disabled even if the watcher stops. Use gaming restore to restore it.");
    } else if review.current == review.target {
        println!(
            "The rule is already restored; only local state and the pending record need review."
        );
    } else {
        println!("Restoring the native rule allows LACT to reevaluate its profiles.");
    }
    println!("LACT may reevaluate profiles and apply saved GPU settings.");
    println!("Stop the watcher or slactlib.service before applying.");
    if !apply {
        println!("Preview only. Use --apply to review and confirm in a terminal.");
    }
    println!("LACT has no atomic compare-and-set; an external client can race after the final live check.");
}

fn check_settings(dir: &Path, expected: &Settings) -> Result<()> {
    if config::load(dir)? != *expected {
        bail!("Local settings changed; review again");
    }
    Ok(())
}

fn check_live(client: &mut Client, name: &str, expected: &Value) -> Result<()> {
    if observe(client, name)?.profile != *expected {
        bail!("LACT profile changed; review again. Any pending rule was kept");
    }
    Ok(())
}

fn show_gpu(profile: &Value) {
    println!("Saved GPU settings (known safe fields):");
    if let Some(gpus) = profile.get("gpus").and_then(Value::as_object) {
        if gpus.is_empty() {
            println!("  No saved GPU entries");
        }
        for (id, gpu) in gpus {
            let safe = slactlib::backup::safe_gpu_settings(gpu).unwrap_or(Value::Null);
            println!("  {}: {}", safe_name(id), safe_name(&safe.to_string()));
        }
    }
    println!("Unknown fields and private values are omitted.");
}

pub struct ApprovalPreview {
    pub profile: String,
    pub gpu: Vec<(String, Value)>,
    pub rule: Value,
    settings: Settings,
    pending: Option<SavedRule>,
    live: Value,
    updated: Settings,
}

fn approval_preview(
    settings: &Settings,
    pending: Option<&SavedRule>,
    live: &Live,
) -> Result<ApprovalPreview> {
    let name = mapped_game(settings, Operation::Approve)?;
    let mut updated = settings.clone();
    match (pending, &settings.exclusive_approval) {
        (None, None) => (),
        (Some(record), Some(approval)) if record.profile == name && live.rule.is_null() => {
            let original = fingerprint_value(&rule_store::with_rule(&live.profile, &record.rule))?;
            let anchor = rule_store::pending_hash(record)?;
            if let Some(hash) = &approval.pending_hash {
                if hash != &anchor {
                    bail!("Pending rule binding changed; review gaming restore");
                }
                if settings.fingerprints.get(name) == Some(&live.hash)
                    && approval.original_hash != original
                {
                    bail!("Exclusive profile hashes disagree; review gaming restore");
                }
            } else if !rule_store::approval_matches(
                record,
                approval,
                &live.hash,
                &original,
                settings.fingerprints.get(name),
            )? {
                bail!("Legacy pending rule cannot be proven; review gaming restore manually");
            }
            updated.exclusive_approval = Some(ExclusiveApproval {
                profile: name.into(),
                original_hash: original,
                pending_hash: Some(anchor),
            });
        }
        _ => bail!("Pending rule and approval disagree; review gaming restore"),
    }
    let gpu = live.profile["gpus"]
        .as_object()
        .context("Missing GPU data")?
        .iter()
        .map(|(id, value)| {
            (
                safe_name(id),
                slactlib::backup::safe_gpu_settings(value).unwrap_or(Value::Null),
            )
        })
        .collect();
    updated.fingerprints.insert(name.into(), live.hash.clone());
    Ok(ApprovalPreview {
        profile: name.into(),
        gpu,
        rule: display_rule(&live.rule),
        settings: settings.clone(),
        pending: pending.cloned(),
        live: live.profile.clone(),
        updated,
    })
}

fn save_approval(client: &mut Client, dir: &Path, preview: &ApprovalPreview) -> Result<Settings> {
    check_settings(dir, &preview.settings)?;
    if rule_store::load()? != preview.pending {
        bail!("Pending rule changed; review again");
    }
    let live = observe(client, &preview.profile)?;
    if live.profile != preview.live {
        bail!("LACT profile changed; review again");
    }
    // Validate the original binding again before saving the local fingerprint.
    let checked = approval_preview(&preview.settings, preview.pending.as_ref(), &live)?;
    if checked.updated != preview.updated {
        bail!("Approval changed; review again");
    }
    check_settings(dir, &preview.settings)?;
    if rule_store::load()? != preview.pending {
        bail!("Pending rule changed; review again");
    }
    config::save(dir, &preview.updated)?;
    check_settings(dir, &preview.updated)?;
    if rule_store::load()? != preview.pending {
        bail!("Pending rule changed during approval; inspect local settings");
    }
    check_live(client, &preview.profile, &preview.live)
        .context("Profile changed during approval; review again before using it")?;
    Ok(preview.updated.clone())
}

#[allow(dead_code, reason = "also compiled by the CLI integration test")]
pub fn preview_game(expected: &Settings) -> Result<ApprovalPreview> {
    let dir = config::directory()?;
    let settings = config::load(&dir)?;
    if settings != *expected {
        bail!("Local settings changed; reopen setup before approving");
    }
    let pending = rule_store::load()?;
    let name = mapped_game(&settings, Operation::Approve)?;
    let mut client = Client::connect(&ipc::socket_path())?;
    let live = observe(&mut client, name)?;
    approval_preview(&settings, pending.as_ref(), &live)
}

#[allow(dead_code, reason = "also compiled by the CLI integration test")]
pub fn apply_game(preview: &ApprovalPreview) -> Result<Settings> {
    let dir = config::directory()?;
    let _lock = Lock::acquire(&dir)
        .context("Stop slactlib.service or the foreground watcher before approving")?;
    let mut client = Client::connect(&ipc::socket_path())?;
    save_approval(&mut client, &dir, preview)
}

fn approve(
    client: &mut Client,
    dir: &Path,
    settings: &Settings,
    pending: Option<&SavedRule>,
    live: &Live,
    apply: bool,
    confirm: impl FnOnce(&Review) -> Result<()>,
) -> Result<()> {
    let preview = approval_preview(settings, pending, live)?;
    println!("Profile: {}", safe_name(&preview.profile));
    if !preview.rule.is_null() {
        println!(
            "Native rule (arguments hidden): {}",
            safe_name(&preview.rule.to_string())
        );
    }
    println!("Saved GPU settings (known safe fields):");
    if preview.gpu.is_empty() {
        println!("  No saved GPU entries");
    }
    for (id, gpu) in &preview.gpu {
        println!("  {}: {}", id, safe_name(&gpu.to_string()));
    }
    println!("Unknown fields and private values are omitted.");
    println!("Approval saves local settings only. Stop the watcher before applying.");
    if !apply {
        println!("Preview only. Use gaming approve --apply to confirm.");
        return Ok(());
    }
    confirm(&Review {
        profile: preview.profile.clone(),
        current: Value::Null,
        target: Value::Null,
    })?;
    save_approval(client, dir, &preview)?;
    println!("Local approval saved.");
    Ok(())
}

// The caller supplies terminal confirmation. Keep all state and IPC checks
// here so the same path can be exercised with a fake daemon.
pub fn execute(
    client: &mut Client,
    dir: &Path,
    op: Operation,
    apply: bool,
    confirm: impl FnOnce(&Review) -> Result<()>,
) -> Result<()> {
    if apply && op == Operation::Status {
        bail!("Status is read only");
    }
    let _lock = if apply {
        Some(Lock::acquire(dir).context("Stop the watcher before applying")?)
    } else {
        None
    };
    let settings = config::load(dir)?;
    let pending = rule_store::load()?;

    if op == Operation::Status {
        let state = client.profiles()?;
        let mappings = settings.effective_mappings();
        let name = &mappings.game;
        println!("Gaming profile: {}", safe_name(name));
        println!(
            "LACT auto: {}",
            if state.auto_switch { "on" } else { "off" }
        );
        println!(
            "DESKTOP follows LACT: {}",
            mappings.desktop == DesktopTarget::Follow
        );
        println!(
            "Native rule: {}",
            match state.profiles.get(name) {
                None => "profile missing",
                Some(rule) if rule.is_null() => "disabled",
                Some(_) => "present",
            }
        );
        println!(
            "Pending restore: {}",
            pending
                .as_ref()
                .map_or("none".into(), |r| safe_name(&r.profile))
        );
        return Ok(());
    }

    let name = mapped_game(&settings, op)?.to_owned();
    let live = observe(client, &name)?;
    if op == Operation::Approve {
        return approve(
            client,
            dir,
            &settings,
            pending.as_ref(),
            &live,
            apply,
            confirm,
        );
    }
    let (record, target, change) = match op {
        Operation::Exclusive => {
            if pending.is_some() || settings.exclusive_approval.is_some() {
                bail!("A pending rule already exists; review gaming restore first");
            }
            if live.rule.is_null() {
                bail!("The mapped profile has no native rule to disable");
            }
            if settings.fingerprints.get(&name) != Some(&live.hash) {
                bail!("Mapped profile fingerprint is not approved; review it with gaming approve first");
            }
            let disabled = rule_store::with_rule(&live.profile, &Value::Null);
            let record = SavedRule {
                profile: name.clone(),
                rule: live.rule.clone(),
                disabled_hash: fingerprint_value(&disabled)?,
            };
            (record, disabled, true)
        }
        Operation::Restore => {
            let record = pending
                .as_ref()
                .context("No pending rule to restore")?
                .clone();
            if record.profile != name {
                bail!("Pending rule does not belong to the mapped Gaming profile");
            }
            if !live.rule.is_null() && live.rule != record.rule {
                bail!("The live rule differs from the pending rule; review LACT manually");
            }
            let disabled = rule_store::with_rule(&live.profile, &Value::Null);
            let disabled_hash = fingerprint_value(&disabled)?;
            let target = rule_store::with_rule(&live.profile, &record.rule);
            let original_hash = fingerprint_value(&target)?;
            let approved = match &settings.exclusive_approval {
                Some(approval) => rule_store::approval_matches(
                    &record,
                    approval,
                    &disabled_hash,
                    &original_hash,
                    settings.fingerprints.get(&name),
                )?,
                None => {
                    settings.fingerprints.get(&name) == Some(&original_hash)
                        && (live.rule == record.rule || record.disabled_hash == disabled_hash)
                }
            };
            if !approved {
                bail!("Restored rule does not match the locally approved profile; review setup and LACT manually");
            }
            let change = live.rule.is_null();
            (record, target, change)
        }
        Operation::Status | Operation::Approve => unreachable!(),
    };
    let review = Review {
        profile: name.clone(),
        current: live.rule.clone(),
        target: if op == Operation::Exclusive {
            Value::Null
        } else {
            record.rule.clone()
        },
    };
    if !live.rule.is_null() {
        println!(
            "Native rule (arguments hidden): {}",
            safe_name(&display_rule(&live.rule).to_string())
        );
    }
    show_gpu(&live.profile);
    show_review(&review, op, apply);
    if !apply {
        return Ok(());
    }
    confirm(&review)?;
    check_settings(dir, &settings)?;
    if rule_store::load()? != pending {
        bail!("Pending rule changed; review again");
    }
    check_live(client, &name, &live.profile)?;
    if op == Operation::Exclusive {
        rule_store::save(&record).context("Could not save the native rule; no LACT change made")?;
        // LACT has no compare and swap. Recheck after the durable backup.
        check_live(client, &name, &live.profile)?;
    }
    check_settings(dir, &settings)?;
    if rule_store::load()?.as_ref() != Some(&record) {
        bail!("Pending rule changed; no further changes made");
    }
    if change {
        // Keep this as the final LACT read after all local checks and writes.
        // SetProfileRule has no CAS, so an outside client can still race here.
        check_live(client, &name, &live.profile)?;
        let rule = if op == Operation::Exclusive {
            None
        } else {
            Some(&record.rule)
        };
        client.set_profile_rule(&name, rule).context(
            "LACT may have changed; the pending rule was kept. Inspect and review restore",
        )?;
    }
    check_live(client, &name, &target)
        .context("Result not confirmed; the pending rule was kept. Inspect LACT manually")?;
    if rule_store::load()?.as_ref() != Some(&record) {
        bail!("Pending rule changed after the LACT request; inspect LACT manually");
    }
    check_settings(dir, &settings).context("Local settings changed; pending rule kept")?;
    let mut updated = settings.clone();
    updated
        .fingerprints
        .insert(name.clone(), fingerprint_value(&target)?);
    match op {
        Operation::Exclusive => {
            updated.exclusive_approval = Some(ExclusiveApproval {
                profile: name.clone(),
                original_hash: live.hash.clone(),
                pending_hash: Some(rule_store::pending_hash(&record)?),
            });
        }
        Operation::Restore => updated.exclusive_approval = None,
        Operation::Status | Operation::Approve => unreachable!(),
    }
    config::save(dir, &updated)
        .context("LACT was verified but local settings could not be saved; pending rule kept. Review gaming restore")?;
    check_settings(dir, &updated).context("Local save not confirmed; pending rule kept")?;
    check_live(client, &name, &target).context("LACT changed; pending rule kept")?;
    if op == Operation::Restore {
        rule_store::clear(&record)
            .context("Rule restored but pending record could not be cleared")?;
    }
    println!("LACT rule and local settings verified. Restart the watcher when ready.");
    Ok(())
}

pub fn run(args: &[String]) -> Result<()> {
    let args: Vec<_> = args.iter().map(String::as_str).collect();
    let (op, apply) = match args.as_slice() {
        [] | ["--help"] | ["-h"] => {
            println!("{HELP}");
            return Ok(());
        }
        ["status"] => (Operation::Status, false),
        ["approve"] => (Operation::Approve, false),
        ["approve", "--apply"] => (Operation::Approve, true),
        ["exclusive"] => (Operation::Exclusive, false),
        ["exclusive", "--apply"] => (Operation::Exclusive, true),
        ["restore"] => (Operation::Restore, false),
        ["restore", "--apply"] => (Operation::Restore, true),
        _ => bail!("{HELP}"),
    };
    if apply && (!io::stdin().is_terminal() || !io::stdout().is_terminal()) {
        bail!("Applying requires an interactive terminal");
    }
    let mut client = Client::connect(&ipc::socket_path())?;
    execute(&mut client, &config::directory()?, op, apply, |_| {
        let word = match op {
            Operation::Approve => "y",
            Operation::Exclusive => "EXCLUSIVE",
            Operation::Restore => "RESTORE",
            Operation::Status => unreachable!(),
        };
        if op == Operation::Approve {
            print!("Approve these saved settings? [y/N] ");
        } else {
            print!("Type {word} to confirm: ");
        }
        io::stdout().flush()?;
        let mut line = String::new();
        io::stdin().lock().take(129).read_line(&mut line)?;
        let answer = line
            .strip_suffix('\n')
            .map(|s| s.strip_suffix('\r').unwrap_or(s));
        if answer != Some(word) && !(op == Operation::Approve && answer == Some("Y")) {
            bail!("Confirmation cancelled");
        }
        Ok(())
    })
}
