//! Local explanations only. Never expose rule contents or hook commands.
use crate::{
    config::Settings,
    ipc::{Client, Profiles},
    policy::Mode,
    setup,
};

pub fn safe_name(name: &str) -> String {
    name.chars().flat_map(|c| {
        if c.is_control() || matches!(c, '\u{200b}'..='\u{200f}' | '\u{2028}'..='\u{202e}' | '\u{2060}'..='\u{206f}' | '\u{feff}') {
            c.escape_default().collect::<String>().chars().collect::<Vec<_>>()
        } else { vec![c] }
    }).collect()
}

fn has_content(value: &serde_json::Value) -> bool {
    match value {
        serde_json::Value::Null => false,
        serde_json::Value::String(s) => !s.is_empty(),
        serde_json::Value::Object(m) => m.values().any(has_content),
        serde_json::Value::Array(a) => a.iter().any(has_content),
        _ => true,
    }
}
pub fn risks(profile: &serde_json::Value) -> (bool, bool) {
    (
        profile.get("rule").is_some_and(has_content),
        profile.get("hooks").is_some_and(has_content),
    )
}
pub fn report(state: &Profiles, settings: &Settings) -> Vec<String> {
    let mut lines = vec![format!(
        "LACT auto: {}",
        if state.auto_switch {
            "on"
        } else {
            "off (manual mode or hold)"
        }
    )];
    lines.push(format!(
        "LACT current: {}",
        state
            .current_profile
            .as_deref()
            .map(safe_name)
            .unwrap_or_else(|| "unnamed baseline".into())
    ));
    if !state.auto_switch {
        lines.push("Hold disabled: manual mode or another hold may be active.".into());
    }
    let names: Vec<_> = state.profiles.keys().cloned().collect();
    for mode in [Mode::Desktop, Mode::Game, Mode::Work] {
        let label = format!("{mode:?}").to_uppercase();
        let suggestions = setup::suggest(mode, &names);
        if suggestions.len() > 1 {
            lines.push(format!(
                "{label}: ambiguous name suggestions: {}; choose explicitly",
                suggestions
                    .iter()
                    .map(|n| safe_name(n))
                    .collect::<Vec<_>>()
                    .join(", ")
            ));
        } else if let Some(n) = suggestions.first() {
            lines.push(format!(
                "{label}: name suggestion {} (case-insensitive alias)",
                safe_name(n)
            ));
        }
        if mode == Mode::Work && !settings.work_enabled {
            continue;
        }
        match settings.target(mode) {
            None => lines.push(format!("{label}: Follow LACT; no idle hold")),
            Some(n) => match state.profiles.get(n) {
                None => lines.push(format!(
                    "{label}: {} is missing; review mapping",
                    safe_name(n)
                )),
                Some(rule) => {
                    let mut line = format!("{label}: {}", safe_name(n));
                    if has_content(rule) {
                        line.push_str("; native rules may be suspended during hold");
                    }
                    if state.profile_hooks.get(n).is_some_and(has_content) {
                        line.push_str("; hooks may run on switch");
                    }
                    lines.push(line);
                }
            },
        }
    }
    if state.profiles.values().any(has_content) {
        lines.push(
            "LACT has native rules; consider Follow LACT for idle. Holds suspend auto switching."
                .into(),
        );
    }
    if let Err(e) = settings.validate_mappings() {
        lines.push(format!("Invalid local mapping: {e}"));
    }
    for (name, rule) in state.profiles.iter().take(128) {
        let mut line = format!("Profile {}", safe_name(name));
        if has_content(rule) {
            line.push_str(": native rules");
        }
        if state.profile_hooks.get(name).is_some_and(has_content) {
            line.push_str("; hooks may run on switch");
        }
        lines.push(line);
    }
    if state.profiles.len() > 128 {
        lines.push("Additional profiles omitted.".into());
    }
    lines
}

pub fn inspect(client: &mut Client, settings: &Settings) -> anyhow::Result<Vec<String>> {
    let state = client.profiles()?;
    let mut lines = report(&state, settings);
    for mode in [Mode::Desktop, Mode::Game, Mode::Work] {
        if let Some(name) = settings.target(mode) {
            match client.fingerprint(name) {
                Ok(hash) if settings.fingerprints.get(name) == Some(&hash) => {}
                Ok(_) => lines.push(format!(
                    "{mode:?}: {} needs consent or changed",
                    safe_name(name)
                )),
                Err(_) => lines.push(format!(
                    "{mode:?}: {} unavailable; verify mapping",
                    safe_name(name)
                )),
            }
        }
    }
    Ok(lines)
}
