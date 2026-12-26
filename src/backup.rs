//! Private, append-only snapshots. GPU data is for inspection, never replayed.
use crate::{
    config::{ProfileMappings, Settings},
    ipc::{fingerprint_value, Client},
};
use anyhow::{bail, Context, Result};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};
use sha2::{Digest, Sha256};
use std::{
    collections::{BTreeMap, BTreeSet},
    ffi::CString,
    fs::{self, File, OpenOptions},
    io::{Read, Write},
    os::{
        fd::{AsRawFd, FromRawFd},
        unix::{
            ffi::OsStrExt,
            fs::{DirBuilderExt, MetadataExt, OpenOptionsExt},
        },
    },
    path::{Path, PathBuf},
    sync::atomic::{AtomicU32, Ordering},
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};

const VERSION: u32 = 2;
const MAX_PROFILES: usize = 128;
const CAPTURE_BUDGET: Duration = Duration::from_secs(30);
const MAX_RECORD: u64 = 4 * 1024 * 1024;
static SEQUENCE: AtomicU32 = AtomicU32::new(0);

pub fn nonce() -> String {
    let time = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_nanos();
    format!(
        "{time:032x}-{:08x}-{:08x}",
        std::process::id(),
        SEQUENCE.fetch_add(1, Ordering::Relaxed)
    )
}

fn valid_id(id: &str) -> bool {
    let bytes = id.as_bytes();
    bytes.len() == 50
        && bytes[32] == b'-'
        && bytes[41] == b'-'
        && bytes
            .iter()
            .enumerate()
            .all(|(i, b)| i == 32 || i == 41 || b.is_ascii_hexdigit())
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct Rules {
    pub games: Vec<String>,
    pub work: Vec<String>,
    pub work_enabled: bool,
    pub steam: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mappings: Option<ProfileMappings>,
}
impl From<&Settings> for Rules {
    fn from(s: &Settings) -> Self {
        Self {
            games: s.games.clone(),
            work: s.work.clone(),
            work_enabled: s.work_enabled,
            steam: s.steam,
            mappings: s.mappings.clone(),
        }
    }
}
impl Rules {
    fn validate(&self) -> Result<()> {
        Settings {
            mappings: self.mappings.clone(),
            work_enabled: self.work_enabled,
            ..Settings::default()
        }
        .validate_mappings()?;
        for list in [&self.games, &self.work] {
            if list.len() > 1024
                || list.iter().any(|s| {
                    s.is_empty()
                        || s.len() > 256
                        || s.chars().any(|c| c.is_control() || c == '/' || c == '\\')
                })
            {
                bail!("Invalid process name in snapshot");
            }
        }
        Ok(())
    }
    pub fn apply(&self, s: &mut Settings) {
        s.games.clone_from(&self.games);
        s.work.clone_from(&self.work);
        s.work_enabled = self.work_enabled;
        s.steam = self.steam;
        s.mappings = self.mappings.clone();
        // Snapshots never supply approval. Keep the local exclusive binding
        // while the draft is reviewed; mapping validation rejects a change
        // that would orphan it.
        s.fingerprints.retain(|name, _| {
            s.exclusive_approval
                .as_ref()
                .is_some_and(|a| &a.profile == name)
        });
    }
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct Snapshot {
    pub rules: Rules,
    /// The unnamed LACT baseline, never a named profile called "Default".
    pub baseline: Option<Value>,
    /// Exact names. None means observed absent (only in imported v1 records).
    pub profiles: BTreeMap<String, Option<Value>>,
    /// False for v1: names outside the recorded keys were not observed.
    pub names_complete: bool,
    pub lact: LactState,
    pub gpu_partial: bool,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct LactState {
    pub auto_switch: bool,
    pub current: Current,
}
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum Current {
    Default,
    Named(String),
    Unknown,
}

// Keep the original field order and enum representation for v1 checksums.
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct LegacySnapshot {
    rules: Rules,
    profiles: BTreeMap<String, Option<Value>>,
    lact: LegacyLactState,
    gpu_partial: bool,
}
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct LegacyLactState {
    auto_switch: bool,
    current: LegacyCurrent,
}
#[derive(Clone, Copy, Debug, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
enum LegacyCurrent {
    Default,
    Desktop,
    Game,
    Work,
    Other,
}
#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct LegacyRecord {
    version: u32,
    id: String,
    kind: Kind,
    phase: Phase,
    complete: bool,
    snapshot: Option<LegacySnapshot>,
}
#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct LegacyEnvelope {
    record: LegacyRecord,
    sha256: String,
}

#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum Kind {
    Apply,
    Manual,
}
#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum Phase {
    Before,
    After,
}
impl Phase {
    fn file(self) -> &'static str {
        match self {
            Self::Before => "before.json",
            Self::After => "after.json",
        }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Record {
    pub version: u32,
    pub id: String,
    pub kind: Kind,
    pub phase: Phase,
    pub complete: bool,
    pub snapshot: Option<Snapshot>,
}
#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Envelope {
    record: Record,
    sha256: String,
}

// Only known GPU fields and constrained scalar values are retained. Unknown
// schema fields are omitted; arbitrary strings, rules and hooks never enter a record.
fn gpu_key(s: &str) -> bool {
    let Some((vendor, rest)) = s.split_once(':') else {
        return false;
    };
    vendor.len() == 4
        && vendor.bytes().all(|b| b.is_ascii_hexdigit())
        && !rest.is_empty()
        && s.len() <= 80
        && rest
            .bytes()
            .all(|b| b.is_ascii_hexdigit() || b":-.".contains(&b))
}
fn gpu_field(s: &str) -> bool {
    const FIELDS: &[&str] = &[
        "fan_control_enabled",
        "fan_control_settings",
        "pmfw_options",
        "nvidia_thermal_options",
        "power_mizer_mode",
        "power_cap",
        "performance_level",
        "power_profile_mode_index",
        "custom_power_profile_mode_hueristics",
        "power_states",
        "uma_carveout",
        "min_core_clock",
        "min_memory_clock",
        "min_voltage",
        "max_core_clock",
        "max_memory_clock",
        "max_voltage",
        "gpu_clock_offsets",
        "mem_clock_offsets",
        "gpu_vf_curve",
        "mem_vf_curve",
        "nvidia_clock_domains",
        "xbar_clock_offset",
        "sys_clock_offset",
        "xbar_voltage_offset",
        "sys_voltage_offset",
        "voltage",
        "clockspeed",
        "clockspeed_offset",
        "mode",
        "static_speed",
        "temperature_key",
        "interval_ms",
        "curve",
        "spindown_delay_ms",
        "change_threshold",
        "auto_threshold",
        "target_temperature",
        "target_temperature_c",
        "acoustic_limit",
        "acoustic_target",
        "minimum_pwm",
        "zero_rpm",
        "zero_rpm_threshold",
        "fan_target_temperature",
        "fan_maximum_speed",
        "slow_ppt_limit",
        "fast_ppt_limit",
        "core",
        "memory",
        "sclk",
        "mclk",
        "socclk",
        "fclk",
        "vclk",
        "dclk",
    ];
    FIELDS.contains(&s) || (!s.is_empty() && s.len() <= 8 && s.bytes().all(|b| b.is_ascii_digit()))
}
fn gpu_value(v: &Value, depth: u8, voltage_offset: bool) -> Option<Value> {
    if depth > 8 {
        return None;
    }
    match v {
        Value::Null | Value::Bool(_) | Value::Number(_) => Some(v.clone()),
        Value::String(s)
            if matches!(
                s.to_ascii_lowercase().as_str(),
                "auto"
                    | "low"
                    | "high"
                    | "manual"
                    | "profile_standard"
                    | "profile_min_sclk"
                    | "profile_min_mclk"
                    | "profile_peak"
                    | "profile_exit"
                    | "curve"
                    | "static"
                    | "edge"
                    | "junction"
                    | "mem"
                    | "memory"
                    | "adaptive"
                    | "prefer_max"
                    | "normal"
            ) =>
        {
            Some(v.clone())
        }
        Value::Array(a) if a.len() <= 1024 => Some(Value::Array(
            a.iter()
                .map(|x| gpu_value(x, depth + 1, voltage_offset))
                .collect::<Option<Vec<_>>>()?,
        )),
        Value::Object(m) if m.len() <= 1024 => {
            let mut out = Map::new();
            for (k, value) in m {
                if k == "voltage_offset" {
                    // Only the v2 GPU root may contain a numeric offset.
                    if voltage_offset && depth == 0 && value.is_number() {
                        out.insert(k.clone(), value.clone());
                    }
                } else if gpu_field(k) {
                    if let Some(value) = gpu_value(value, depth + 1, voltage_offset) {
                        out.insert(k.clone(), value);
                    }
                }
            }
            Some(Value::Object(out))
        }
        _ => None,
    }
}
// Use the same allowlist for interactive approval as for snapshots.
pub fn safe_gpu_settings(gpu: &Value) -> Option<Value> {
    gpu.as_object()?;
    gpu_value(gpu, 0, true)
}

pub fn gpu_settings(profile: &Value) -> Value {
    gpu_settings_version(profile, true)
}

fn gpu_settings_version(profile: &Value, voltage_offset: bool) -> Value {
    let mut out = Map::new();
    if let Some(gpus) = profile.get("gpus").and_then(Value::as_object) {
        for (id, gpu) in gpus.iter().take(64) {
            if gpu_key(id) && gpu.is_object() {
                if let Some(value) = gpu_value(gpu, 0, voltage_offset) {
                    out.insert(id.clone(), value);
                }
            }
        }
    }
    Value::Object(out)
}

fn read_rules(dir: &Path) -> Result<Rules> {
    let parent = OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_DIRECTORY | libc::O_NOFOLLOW | libc::O_CLOEXEC)
        .open(dir)?;
    let meta = parent.metadata()?;
    if meta.uid() != unsafe { libc::geteuid() } || meta.mode() & 0o022 != 0 {
        bail!("Unsafe configuration directory");
    }
    let file = match open_at(&parent, "config.json", libc::O_RDONLY | libc::O_NONBLOCK, 0) {
        Ok(file) => file,
        Err(e)
            if e.downcast_ref::<std::io::Error>()
                .and_then(|e| e.raw_os_error())
                == Some(libc::ENOENT) =>
        {
            return Ok(Rules::from(&Settings {
                steam: true,
                ..Settings::default()
            }));
        }
        Err(e) => return Err(e),
    };
    let meta = file.metadata()?;
    if !meta.is_file()
        || meta.uid() != unsafe { libc::geteuid() }
        || meta.nlink() != 1
        || meta.mode() & 0o022 != 0
    {
        bail!("Unsafe configuration file");
    }
    let mut bytes = Vec::new();
    file.take(1024 * 1024 + 1).read_to_end(&mut bytes)?;
    if bytes.len() > 1024 * 1024 {
        bail!("Configuration exceeds size limit");
    }
    let settings: Settings = serde_json::from_slice(&bytes)?;
    Ok(Rules::from(&settings))
}

fn valid_profile_name(name: &str) -> bool {
    !name.is_empty()
        && name.len() <= 256
        && !name.chars().any(|c| {
            c.is_control()
                || matches!(c, '\u{200b}'..='\u{200f}' | '\u{2028}'..='\u{202e}'
                    | '\u{2060}'..='\u{206f}' | '\u{feff}')
        })
}

fn check_budget(start: Instant) -> Result<()> {
    if start.elapsed() > CAPTURE_BUDGET {
        bail!("LACT snapshot exceeded the time limit");
    }
    Ok(())
}

pub fn capture(client: &mut Client, dir: &Path) -> Result<Snapshot> {
    Ok(capture_with_fingerprints(client, dir)?.snapshot)
}

// Full profile hashes are transient verification data. They are never part of
// the serialized snapshot, which contains only allowlisted GPU fields.
pub struct Capture {
    pub snapshot: Snapshot,
    pub fingerprints: BTreeMap<String, String>,
}

pub fn capture_with_fingerprints(client: &mut Client, dir: &Path) -> Result<Capture> {
    let rules = read_rules(dir)?;
    rules.validate()?;
    let start = Instant::now();
    let listed = client.profiles()?;
    if listed.profiles.len() > MAX_PROFILES
        || listed.profiles.keys().any(|n| !valid_profile_name(n))
        || listed
            .current_profile
            .as_deref()
            .is_some_and(|n| !valid_profile_name(n))
    {
        bail!("LACT profile names or count exceed snapshot limits");
    }
    let lact = LactState {
        auto_switch: listed.auto_switch,
        current: listed
            .current_profile
            .clone()
            .map_or(Current::Default, Current::Named),
    };
    let mut gpu_partial = false;
    let mut total = 0usize;
    let mut fingerprints = Vec::new();
    let mut extract = |name: Option<&str>| -> Result<Value> {
        check_budget(start)?;
        let profile = client.profile(name)?;
        check_budget(start)?;
        fingerprints.push((name.map(str::to_owned), fingerprint_value(&profile)?));
        if profile.get("gpus").is_some_and(|g| !g.is_object()) {
            bail!("Invalid GPU data");
        }
        let saved = gpu_settings(&profile);
        let original = profile.get("gpus");
        gpu_partial |= original != Some(&saved);
        total = total
            .checked_add(serde_json::to_vec(&saved)?.len())
            .context("Snapshot size overflow")?;
        if total as u64 > MAX_RECORD / 2 {
            bail!("GPU snapshot exceeds size limit");
        }
        Ok(saved)
    };
    let baseline = Some(extract(None)?);
    let mut profiles = BTreeMap::new();
    for name in listed.profiles.keys() {
        profiles.insert(name.clone(), Some(extract(Some(name))?));
    }
    // The list can stay unchanged while a profile is edited. Re-read all
    // profiles before accepting a snapshot; hashes never leave this process.
    for (name, expected) in &fingerprints {
        check_budget(start)?;
        if fingerprint_value(&client.profile(name.as_deref())?)? != *expected {
            bail!("A LACT profile changed during capture; retry");
        }
    }
    if read_rules(dir)? != rules {
        bail!("Local rules changed during capture; retry");
    }
    check_budget(start)?;
    let end = client.profiles()?;
    check_budget(start)?;
    if listed.profiles.keys().ne(end.profiles.keys())
        || listed.current_profile != end.current_profile
        || listed.auto_switch != end.auto_switch
    {
        bail!("LACT profile list or state changed during capture; retry");
    }
    let snapshot = Snapshot {
        rules,
        baseline,
        profiles,
        names_complete: true,
        lact,
        gpu_partial,
    };
    Ok(Capture {
        snapshot,
        fingerprints: fingerprints
            .into_iter()
            .filter_map(|(name, hash)| name.map(|n| (n, hash)))
            .collect(),
    })
}

fn cstr(s: &str) -> Result<CString> {
    Ok(CString::new(s)?)
}
fn owned_fd(fd: libc::c_int) -> Result<File> {
    if fd < 0 {
        return Err(std::io::Error::last_os_error().into());
    }
    // The syscall returned a new descriptor.
    Ok(unsafe { File::from_raw_fd(fd) })
}
fn private(file: &File, dir: bool) -> Result<()> {
    let m = file.metadata()?;
    if m.uid() != unsafe { libc::geteuid() }
        || (!dir && m.nlink() != 1)
        || m.mode() & 0o077 != 0
        || if dir { !m.is_dir() } else { !m.is_file() }
    {
        bail!("Snapshot storage must be owned by this user and private");
    }
    Ok(())
}
fn open_at(parent: &File, name: &str, flags: i32, mode: libc::mode_t) -> Result<File> {
    let name = cstr(name)?;
    owned_fd(unsafe {
        libc::openat(
            parent.as_raw_fd(),
            name.as_ptr(),
            flags | libc::O_NOFOLLOW | libc::O_CLOEXEC,
            mode,
        )
    })
}
fn child_dir(parent: &File, name: &str, create: bool) -> Result<File> {
    if create {
        let n = cstr(name)?;
        let rc = unsafe { libc::mkdirat(parent.as_raw_fd(), n.as_ptr(), 0o700) };
        if rc != 0 && std::io::Error::last_os_error().raw_os_error() != Some(libc::EEXIST) {
            return Err(std::io::Error::last_os_error().into());
        }
    }
    let dir = open_at(parent, name, libc::O_RDONLY | libc::O_DIRECTORY, 0)?;
    private(&dir, true)?;
    Ok(dir)
}
fn digest<T: Serialize>(record: &T) -> Result<String> {
    Ok(format!("{:x}", Sha256::digest(serde_json::to_vec(record)?)))
}
fn validate_snapshot(s: &Snapshot) -> Result<()> {
    s.rules.validate()?;
    if s.profiles.len() > MAX_PROFILES
        || s.profiles.keys().any(|n| !valid_profile_name(n))
        || matches!(&s.lact.current, Current::Named(n) if !valid_profile_name(n))
        || (s.names_complete && s.profiles.values().any(Option::is_none))
    {
        bail!("Invalid profile names or coverage in snapshot");
    }
    for gpu in s.baseline.iter().chain(s.profiles.values().flatten()) {
        let wrapper = serde_json::json!({"gpus": gpu});
        if gpu_settings(&wrapper) != *gpu {
            bail!("Invalid GPU data in snapshot");
        }
    }
    Ok(())
}

fn convert_legacy(s: LegacySnapshot) -> Result<Snapshot> {
    if s.profiles.len() > 4
        || s.profiles
            .keys()
            .any(|n| !matches!(n.as_str(), "Default" | "DESKTOP" | "GAME" | "WORK"))
    {
        bail!("Invalid v1 profile names");
    }
    // Validate with the original v1 allowlist before converting to v2.
    for gpu in s.profiles.values().flatten() {
        let wrapper = serde_json::json!({"gpus": gpu});
        if gpu_settings_version(&wrapper, false) != *gpu {
            bail!("Invalid v1 GPU data in snapshot");
        }
    }
    let mut profiles = s.profiles;
    let baseline = profiles.remove("Default").flatten();
    let current = match s.lact.current {
        LegacyCurrent::Default => Current::Default,
        LegacyCurrent::Desktop => Current::Named("DESKTOP".into()),
        LegacyCurrent::Game => Current::Named("GAME".into()),
        LegacyCurrent::Work => Current::Named("WORK".into()),
        LegacyCurrent::Other => Current::Unknown,
    };
    let snapshot = Snapshot {
        rules: s.rules,
        baseline,
        profiles,
        names_complete: false,
        lact: LactState {
            auto_switch: s.lact.auto_switch,
            current,
        },
        gpu_partial: s.gpu_partial,
    };
    validate_snapshot(&snapshot)?;
    Ok(snapshot)
}

fn decode(bytes: &[u8]) -> Result<Record> {
    #[derive(Deserialize)]
    struct Header {
        record: HeaderRecord,
    }
    #[derive(Deserialize)]
    struct HeaderRecord {
        version: u32,
    }
    let header: Header = serde_json::from_slice(bytes).context("Corrupt snapshot")?;
    match header.record.version {
        1 => {
            let e: LegacyEnvelope = serde_json::from_slice(bytes).context("Invalid v1 snapshot")?;
            if digest(&e.record)? != e.sha256 {
                bail!("Invalid snapshot checksum");
            }
            let r = e.record;
            Ok(Record {
                version: r.version,
                id: r.id,
                kind: r.kind,
                phase: r.phase,
                complete: r.complete,
                snapshot: r.snapshot.map(convert_legacy).transpose()?,
            })
        }
        2 => {
            let e: Envelope = serde_json::from_slice(bytes).context("Invalid v2 snapshot")?;
            if digest(&e.record)? != e.sha256 {
                bail!("Invalid snapshot checksum");
            }
            Ok(e.record)
        }
        _ => bail!("Unsupported snapshot version"),
    }
}

enum Presence<'a> {
    Present(&'a Value),
    Absent,
    Unknown,
}
fn presence<'a>(s: &'a Snapshot, name: &str) -> Presence<'a> {
    match s.profiles.get(name) {
        Some(Some(gpu)) => Presence::Present(gpu),
        Some(None) => Presence::Absent,
        None if s.names_complete => Presence::Absent,
        None => Presence::Unknown,
    }
}

fn caps(gpu: &Value) -> BTreeMap<String, Value> {
    gpu.as_object()
        .into_iter()
        .flatten()
        .filter_map(|(id, fields)| fields.get("power_cap").map(|cap| (id.clone(), cap.clone())))
        .collect()
}
fn cap_text(value: Option<&Value>, gpu_present: bool, partial: bool) -> String {
    match value {
        Some(Value::Number(n)) => n.to_string(),
        Some(Value::Null) => "unset".into(),
        Some(_) => "unavailable".into(),
        None if gpu_present && !partial => "unset".into(),
        None => "not captured".into(),
    }
}
fn cap_lines(before: Option<&Value>, after: Option<&Value>, partial: bool) -> Vec<String> {
    let a = before.map(caps).unwrap_or_default();
    let b = after.map(caps).unwrap_or_default();
    let ids: BTreeSet<_> = a.keys().chain(b.keys()).collect();
    ids.into_iter()
        .filter_map(|id| {
            let from = cap_text(a.get(id), before.and_then(|v| v.get(id)).is_some(), partial);
            let to = cap_text(b.get(id), after.and_then(|v| v.get(id)).is_some(), partial);
            (from != to).then(|| format!("  {id} power_cap: {from} -> {to}"))
        })
        .collect()
}

/// Compare only the stored GPU fields and local rules. Unknown v1 names are
/// never interpreted as absent. Inputs must have passed snapshot validation.
// A difference in fields present on both sides is observable even when
// other GPU fields were omitted. Missing fields alone cannot prove a change.
fn observed_difference(a: &Value, b: &Value) -> bool {
    match (a, b) {
        (Value::Object(x), Value::Object(y)) => x.iter().any(|(key, value)| {
            y.get(key)
                .is_some_and(|other| observed_difference(value, other))
        }),
        (Value::Array(x), Value::Array(y)) => x
            .iter()
            .zip(y)
            .any(|(value, other)| observed_difference(value, other)),
        (Value::Object(_) | Value::Array(_), _) | (_, Value::Object(_) | Value::Array(_)) => false,
        _ => a != b,
    }
}

fn current_text(current: &Current) -> String {
    match current {
        Current::Default => "Default baseline".into(),
        Current::Named(name) => format!(
            "Profile {}",
            serde_json::to_string(name).expect("string serialization")
        ),
        Current::Unknown => "Unknown".into(),
    }
}

pub fn compare(before: &Snapshot, after: &Snapshot, complete: bool) -> Vec<String> {
    let partial = before.gpu_partial || after.gpu_partial || !complete;
    let mut lines = vec![
        format!("Local rules changed: {}", before.rules != after.rules),
        if matches!(before.lact.current, Current::Unknown)
            || matches!(after.lact.current, Current::Unknown)
        {
            "LACT state: Unknown".into()
        } else {
            format!(
                "LACT state changed: {} (current: {} -> {}; auto: {} -> {})",
                before.lact != after.lact,
                current_text(&before.lact.current),
                current_text(&after.lact.current),
                before.lact.auto_switch,
                after.lact.auto_switch
            )
        },
        "Scope: stored GPU fields and slactlib rules; not live hardware or all LACT settings."
            .into(),
    ];
    let baseline_status = match (&before.baseline, &after.baseline) {
        (Some(a), Some(b)) if partial => {
            if observed_difference(a, b) {
                "Modified (Partial)"
            } else {
                "Partial"
            }
        }
        (Some(a), Some(b)) if a == b => "Unchanged",
        (Some(_), Some(_)) => "Modified",
        _ => "Unknown",
    };
    lines.push(format!("Default baseline: {baseline_status}"));
    lines.extend(cap_lines(
        before.baseline.as_ref(),
        after.baseline.as_ref(),
        partial,
    ));
    let names: BTreeSet<_> = before
        .profiles
        .keys()
        .chain(after.profiles.keys())
        .collect();
    for name in names {
        let a = presence(before, name);
        let b = presence(after, name);
        let status = match (&a, &b) {
            (Presence::Unknown, _) | (_, Presence::Unknown) => "Not captured",
            (Presence::Absent, Presence::Present(_)) => "Added",
            (Presence::Present(_), Presence::Absent) => "Removed",
            (Presence::Absent, Presence::Absent) => "Unchanged (absent)",
            (Presence::Present(x), Presence::Present(y)) if partial => {
                if observed_difference(x, y) {
                    "Modified (Partial)"
                } else {
                    "Partial"
                }
            }
            (Presence::Present(x), Presence::Present(y)) if x == y => "Unchanged",
            _ => "Modified",
        };
        // JSON quoting preserves spaces and makes the name boundary explicit.
        let quoted = serde_json::to_string(name).expect("string serialization");
        lines.push(format!("Profile {quoted}: {status}"));
        let av = match a {
            Presence::Present(v) => Some(v),
            _ => None,
        };
        let bv = match b {
            Presence::Present(v) => Some(v),
            _ => None,
        };
        if !matches!(status, "Not captured") {
            lines.extend(cap_lines(av, bv, partial));
        }
    }
    if !before.names_complete || !after.names_complete {
        lines.push("Other names: Not captured (legacy coverage)".into());
    }
    if partial {
        lines.push("GPU comparison: Partial; omitted fields may differ.".into());
    }
    lines
}

pub struct Store {
    root: File,
}
impl Store {
    fn state_home() -> Result<PathBuf> {
        let path: PathBuf = std::env::var_os("XDG_STATE_HOME")
            .filter(|p| !p.is_empty())
            .map(PathBuf::from)
            .or_else(|| std::env::var_os("HOME").map(|p| PathBuf::from(p).join(".local/state")))
            .context("Cannot locate XDG state directory")?;
        if !path.is_absolute() {
            bail!("XDG_STATE_HOME must be absolute");
        }
        Ok(path)
    }
    pub fn open() -> Result<Self> {
        Self::open_at(&Self::state_home()?)
    }
    pub fn existing() -> Result<Self> {
        Self::open_at_impl(&Self::state_home()?, false)
    }
    pub fn open_at(path: &Path) -> Result<Self> {
        Self::open_at_impl(path, true)
    }
    fn open_at_impl(path: &Path, create: bool) -> Result<Self> {
        if create {
            fs::DirBuilder::new()
                .recursive(true)
                .mode(0o700)
                .create(path)?;
        }
        let base = OpenOptions::new()
            .read(true)
            .custom_flags(libc::O_DIRECTORY | libc::O_NOFOLLOW | libc::O_CLOEXEC)
            .open(path)?;
        let m = base.metadata()?;
        if m.uid() != unsafe { libc::geteuid() } || m.mode() & 0o022 != 0 {
            bail!("Unsafe XDG state directory");
        }
        let app = child_dir(&base, "slactlib", create)?;
        Ok(Self {
            root: child_dir(&app, "backups", create)?,
        })
    }
    fn dir(&self, id: &str) -> Result<File> {
        if !valid_id(id) {
            bail!("Invalid snapshot ID");
        }
        child_dir(&self.root, id, false)
    }
    fn write(dir: &File, record: &Record) -> Result<()> {
        if let Some(s) = &record.snapshot {
            validate_snapshot(s)?;
        }
        let envelope = Envelope {
            record: record.clone(),
            sha256: digest(record)?,
        };
        let data = serde_json::to_vec_pretty(&envelope)?;
        if data.len() as u64 > MAX_RECORD {
            bail!("Snapshot exceeds size limit");
        }
        let tmp = format!(".{}.tmp", nonce());
        let mut file = open_at(
            dir,
            &tmp,
            libc::O_WRONLY | libc::O_CREAT | libc::O_EXCL,
            0o600,
        )?;
        let result = (|| -> Result<()> {
            file.write_all(&data)?;
            file.sync_all()?;
            let from = cstr(&tmp)?;
            let to = cstr(record.phase.file())?;
            let rc = unsafe {
                libc::renameat2(
                    dir.as_raw_fd(),
                    from.as_ptr(),
                    dir.as_raw_fd(),
                    to.as_ptr(),
                    libc::RENAME_NOREPLACE,
                )
            };
            if rc != 0 {
                return Err(std::io::Error::last_os_error().into());
            }
            dir.sync_all()?;
            Ok(())
        })();
        if result.is_err() {
            if let Ok(tmp) = cstr(&tmp) {
                unsafe {
                    libc::unlinkat(dir.as_raw_fd(), tmp.as_ptr(), 0);
                }
            }
        }
        result
    }
    pub fn begin(&self, kind: Kind, snapshot: Snapshot) -> Result<String> {
        validate_snapshot(&snapshot)?;
        let id = nonce();
        let name = cstr(&id)?;
        let rc = unsafe { libc::mkdirat(self.root.as_raw_fd(), name.as_ptr(), 0o700) };
        if rc != 0 {
            return Err(std::io::Error::last_os_error().into());
        }
        let dir = self.dir(&id)?;
        Self::write(
            &dir,
            &Record {
                version: VERSION,
                id: id.clone(),
                kind,
                phase: Phase::Before,
                complete: false,
                snapshot: Some(snapshot),
            },
        )?;
        self.root.sync_all()?;
        Ok(id)
    }
    fn read_checked(&self, id: &str, phase: Phase) -> Result<(Record, Vec<u8>)> {
        let dir = self.dir(id)?;
        let file = open_at(&dir, phase.file(), libc::O_RDONLY | libc::O_NONBLOCK, 0)?;
        private(&file, false)?;
        let mut bytes = Vec::new();
        file.take(MAX_RECORD + 1).read_to_end(&mut bytes)?;
        if bytes.len() as u64 > MAX_RECORD {
            bail!("Snapshot exceeds size limit");
        }
        let record = decode(&bytes)?;
        if record.id != id || record.phase != phase {
            bail!("Invalid snapshot ID or phase");
        }
        if let Some(s) = &record.snapshot {
            validate_snapshot(s)?;
        }
        if (phase == Phase::Before && (record.complete || record.snapshot.is_none()))
            || (record.complete && record.snapshot.is_none())
        {
            bail!("Invalid snapshot status");
        }
        Ok((record, bytes))
    }

    pub fn read(&self, id: &str, phase: Phase) -> Result<Record> {
        Ok(self.read_checked(id, phase)?.0)
    }

    /// Show the verified record in its original format, including v1.
    pub fn record_json(&self, id: &str, phase: Phase) -> Result<String> {
        let (record, bytes) = self.read_checked(id, phase)?;
        if record.version == 1 {
            let legacy: LegacyEnvelope = serde_json::from_slice(&bytes)?;
            Ok(serde_json::to_string_pretty(&legacy.record)?)
        } else {
            Ok(serde_json::to_string_pretty(&record)?)
        }
    }

    pub fn finish(&self, id: &str, snapshot: Option<Snapshot>, complete: bool) -> Result<()> {
        if complete && snapshot.is_none() {
            bail!("Complete snapshot requires observed state");
        }
        let before = self.read(id, Phase::Before)?;
        let dir = self.dir(id)?;
        Self::write(
            &dir,
            &Record {
                version: VERSION,
                id: id.into(),
                kind: before.kind,
                phase: Phase::After,
                complete,
                snapshot,
            },
        )
    }
    pub fn list(&self) -> Result<Vec<String>> {
        // The proc fd path refers to the already verified directory, not user input.
        let path = PathBuf::from(format!("/proc/self/fd/{}", self.root.as_raw_fd()));
        let mut ids = Vec::new();
        for entry in fs::read_dir(path)? {
            let name = entry?.file_name();
            let bytes = name.as_bytes();
            if let Ok(id) = std::str::from_utf8(bytes) {
                if valid_id(id) {
                    ids.push(id.to_owned());
                }
            }
        }
        ids.sort();
        ids.reverse();
        Ok(ids)
    }
}

// Mutation is not entered until before.json is durable. Even if the operation
// fails, attempt a fresh observation and persist an incomplete result.
pub fn transaction<C, T>(
    store: &Store,
    context: &mut C,
    before: Snapshot,
    apply: impl FnOnce(&mut C) -> Result<T, String>,
    observe: impl FnOnce(&mut C) -> Result<Snapshot>,
) -> Result<(T, String), String> {
    transaction_checked(store, context, before, apply, observe, |_| true)
}

// Keep the observed after state even when it differs from the reviewed plan.
pub fn transaction_checked<C, T>(
    store: &Store,
    context: &mut C,
    before: Snapshot,
    apply: impl FnOnce(&mut C) -> Result<T, String>,
    observe: impl FnOnce(&mut C) -> Result<Snapshot>,
    verify: impl FnOnce(&Snapshot) -> bool,
) -> Result<(T, String), String> {
    let id = store
        .begin(Kind::Apply, before)
        .map_err(|_| "Cannot save the before snapshot; Apply was blocked.".to_owned())?;
    let result = apply(context);
    let observed = observe(context);
    let verified = observed.as_ref().is_ok_and(verify);
    let complete = result.is_ok() && verified;
    if store.finish(&id, observed.ok(), complete).is_err() {
        return Err(format!("Snapshot {id}: result could not be saved; state is incomplete. Inspect LACT and local settings."));
    }
    match (result, complete) {
        (Ok(value), true) => Ok((value, id)),
        (Err(error), _) => Err(format!("{error} Snapshot {id}: incomplete.")),
        _ => Err(format!("Snapshot {id}: result could not be verified; state is incomplete. Inspect LACT and local settings.")),
    }
}
