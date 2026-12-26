use crate::{
    config::Settings,
    ipc::{fingerprint_value, Client},
    policy::Mode,
};
use anyhow::{bail, Context, Result};
use std::collections::BTreeMap;

pub fn suggest(mode: Mode, names: &[String]) -> Vec<String> {
    names
        .iter()
        .filter(|name| match mode {
            Mode::Desktop => name.eq_ignore_ascii_case("desktop"),
            Mode::Game => name.eq_ignore_ascii_case("game") || name.eq_ignore_ascii_case("gaming"),
            Mode::Work => false,
        })
        .cloned()
        .collect()
}

pub fn active_names(settings: &Settings) -> Result<Vec<String>> {
    settings.validate_mappings()?;
    Ok([Mode::Desktop, Mode::Game, Mode::Work]
        .into_iter()
        .filter_map(|mode| settings.target(mode).map(str::to_owned))
        .collect())
}

// Missing profiles may only be created after an explicit selection.
pub fn preview_mapped(
    client: &mut Client,
    settings: &Settings,
    create: &std::collections::BTreeSet<String>,
) -> Result<Vec<Item>> {
    let state = client.profiles()?;
    if settings.mappings.is_none() && settings.fingerprints.is_empty() && !state.profiles.is_empty()
    {
        bail!("Existing LACT profiles found; choose exact names in Profile mappings first");
    }
    active_names(settings)?.into_iter().map(|name| {
        let existing = if state.profiles.contains_key(&name) {
            Some(client.fingerprint(&name)?)
        } else if create.contains(&name) && matches!(name.as_str(), "DESKTOP" | "GAME" | "WORK") {
            None
        } else {
            bail!("Selected profile is missing; select an existing profile or explicitly create a canonical one");
        };
        let consent = existing.as_ref().is_some_and(|hash| settings.fingerprints.get(&name) == Some(hash));
        Ok(Item { name, existing, consent })
    }).collect()
}

pub fn names(work: bool) -> Vec<&'static str> {
    let mut names = vec!["DESKTOP", "GAME"];
    if work {
        names.push("WORK");
    }
    names
}

#[derive(Clone, Debug)]
pub struct Item {
    pub name: String,
    pub existing: Option<String>,
    pub consent: bool,
}

pub fn preview(client: &mut Client, work: bool) -> Result<Vec<Item>> {
    let state = client.profiles()?;
    names(work)
        .into_iter()
        .map(|name| {
            let existing = if state.profiles.contains_key(name) {
                Some(client.fingerprint(name)?)
            } else {
                None
            };
            Ok(Item {
                name: name.into(),
                existing,
                consent: false,
            })
        })
        .collect()
}

// The caller must display this exact plan and obtain confirmation before calling.
pub fn apply(
    client: &mut Client,
    plan: &[Item],
    default_baseline: Option<&str>,
    settings: &mut Settings,
) -> Result<()> {
    let unique: std::collections::BTreeSet<_> = plan.iter().map(|i| &i.name).collect();
    if unique.len() != plan.len() {
        bail!("Duplicate profile targets");
    }
    if plan.iter().any(|i| i.existing.is_some() && !i.consent) {
        bail!("Нужно согласие на каждый существующий профиль");
    }
    let mut completed = Vec::new();
    let result = (|| -> Result<BTreeMap<String, String>> {
        let mut fingerprints = BTreeMap::new();
        for item in plan {
            let state = client.profiles()?;
            let fingerprint = match (&item.existing, state.profiles.contains_key(&item.name)) {
                (Some(expected), true) if client.fingerprint(&item.name)? == *expected => {
                    expected.clone()
                }
                (None, false) => {
                    // The daemon can change its baseline between Review and
                    // each create. Keep the actual GPU value for comparison.
                    let baseline = if let Some(expected) = default_baseline {
                        let profile = client.profile(None)?;
                        if fingerprint_value(&profile)? != expected {
                            bail!("The LACT baseline changed; review and consent again");
                        }
                        Some((
                            expected,
                            profile
                                .get("gpus")
                                .filter(|v| v.is_object())
                                .context("The LACT baseline GPU data is unavailable")?
                                .clone(),
                        ))
                    } else {
                        None
                    };
                    client.create(&item.name, baseline.is_some())?;
                    completed.push(item.name.clone());
                    let created = client.profile(Some(&item.name))?;
                    let no_rule = created.get("rule").is_none_or(|v| v.is_null());
                    let no_hooks = created.get("hooks").is_none_or(|v| {
                        v.as_object()
                            .is_some_and(|m| m.values().all(|v| v.is_null()))
                    });
                    let no_gpus = created
                        .get("gpus")
                        .is_none_or(|v| v.as_object().is_some_and(|m| m.is_empty()));
                    if let Some((expected_hash, expected_gpu)) = &baseline {
                        let current = client.profile(None)?;
                        if fingerprint_value(&current)? != *expected_hash
                            || created.get("gpus") != Some(expected_gpu)
                        {
                            bail!("The LACT baseline or created GPU data changed; review and consent again");
                        }
                    }
                    if !no_rule || !no_hooks || (baseline.is_none() && !no_gpus) {
                        bail!(
                            "Созданный профиль {} неожиданно изменён; требуется повторный просмотр",
                            item.name
                        );
                    }
                    fingerprint_value(&created)?
                }
                _ => bail!("Профиль {} изменился после предпросмотра", item.name),
            };
            fingerprints.insert(item.name.clone(), fingerprint);
        }
        Ok(fingerprints)
    })();
    settings.fingerprints = result.with_context(|| {
        format!(
            "Созданы в этом запуске: {:?}. Проверьте фактический список и повторите просмотр",
            completed
        )
    })?;
    Ok(())
}
