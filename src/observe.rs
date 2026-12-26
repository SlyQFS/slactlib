//! Process evidence and a bounded, identity-aware Linux inventory.
use crate::{config::Settings, policy::Mode, process};
use std::{
    collections::{BTreeMap, BTreeSet},
    fs, io,
    os::unix::fs::MetadataExt,
    path::{Path, PathBuf},
    time::{Duration, Instant},
};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Identity {
    pub pid: u32,
    pub start: u64,
    pub dev: u64,
    pub ino: u64,
}

#[derive(Clone, Debug)]
pub struct Evidence {
    pub name: String,
    pub path: String,
    pub launcher: bool,
    pub runtime: bool,
    pub steam: bool,
    pub graphics: bool,
}

#[derive(Default)]
pub struct Cache(BTreeMap<u32, (Identity, Evidence)>);
impl Cache {
    pub fn get(&self, id: Identity) -> Option<&Evidence> {
        self.0
            .get(&id.pid)
            .filter(|(old, _)| *old == id)
            .map(|(_, e)| e)
    }
    pub fn insert(&mut self, id: Identity, evidence: Evidence) {
        self.0.insert(id.pid, (id, evidence));
    }
    pub fn exec(&mut self, pid: u32) {
        self.0.remove(&pid);
    }
    pub fn retain(&mut self, live: &BTreeSet<u32>) {
        self.0.retain(|pid, _| live.contains(pid));
    }
    pub fn evidence(&self) -> impl Iterator<Item = &Evidence> {
        self.0.values().map(|(_, e)| e)
    }
}

fn plausible(path: &str, name: &str) -> bool {
    let p = path.replace('\\', "/").to_ascii_lowercase();
    let n = name.to_ascii_lowercase();
    let parts: Vec<_> = p.split('/').collect();
    if parts.last().copied() != Some(n.as_str())
        || process::compatibility_tool_path(&parts)
        || parts.iter().any(|s| {
            matches!(
                *s,
                "windows" | "system32" | "syswow64" | "proton" | "steamworks shared"
            ) || s.contains("pressure-vessel")
                || s.contains("steamlinuxruntime")
        })
    {
        return false;
    }
    p.contains("/steamapps/common/")
        || p.contains("/games/")
        || p.contains("/gog games/")
        || (p.ends_with(".exe") && (p.contains("/drive_c/") || p.as_bytes().get(1) == Some(&b':')))
}

fn game(e: &Evidence, steam: bool) -> bool {
    if process::helper(&e.name) || !plausible(&e.path, &e.name) {
        return false;
    }
    if e.steam {
        return steam && (!steam_wine_child(e) || e.graphics);
    }
    e.graphics && (e.launcher || e.runtime)
}

fn steam_wine_child(e: &Evidence) -> bool {
    e.runtime && e.name.to_ascii_lowercase().ends_with(".exe")
}

fn needs_graphics(e: &Evidence) -> bool {
    if e.steam {
        steam_wine_child(e)
    } else {
        e.runtime || e.launcher
    }
}

pub fn classify(items: &[Evidence], settings: &Settings) -> Mode {
    classify_iter(items.iter(), settings, true)
}
pub fn classify_iter<'a>(
    items: impl Iterator<Item = &'a Evidence>,
    settings: &Settings,
    automatic: bool,
) -> Mode {
    let mut work = false;
    for e in items {
        if settings.games.contains(&e.name) || (automatic && game(e, settings.steam)) {
            return Mode::Game;
        }
        work |= settings.work_enabled && settings.work.contains(&e.name);
    }
    if work {
        Mode::Work
    } else {
        Mode::Desktop
    }
}

// A stale entry can be removed, but only a verified live name can be added.
pub fn toggle_live(list: &mut Vec<String>, name: &str, live: bool) -> bool {
    if list.iter().any(|n| n == name) {
        list.retain(|n| n != name);
        true
    } else if live {
        list.push(name.into());
        true
    } else {
        false
    }
}

#[derive(Debug, PartialEq, Eq)]
pub enum Event {
    Ack(i32),
    Exec(u32),
}

#[derive(Debug, PartialEq, Eq)]
pub struct DecodeError;

pub fn decode(bytes: &[u8]) -> Result<Option<Event>, DecodeError> {
    let u32_at = |i: usize| -> Result<u32, DecodeError> {
        Ok(u32::from_ne_bytes(
            bytes
                .get(i..i + 4)
                .ok_or(DecodeError)?
                .try_into()
                .map_err(|_| DecodeError)?,
        ))
    };
    let length = u32_at(0)? as usize;
    if length < 56 || length > bytes.len() || u32_at(16)? != 1 || u32_at(20)? != 1 {
        return Err(DecodeError);
    }
    let cn_len = u16::from_ne_bytes(
        bytes
            .get(32..34)
            .ok_or(DecodeError)?
            .try_into()
            .map_err(|_| DecodeError)?,
    ) as usize;
    if cn_len < 20 || 36 + cn_len > length {
        return Err(DecodeError);
    }
    match u32_at(36)? {
        0 => Ok(Some(Event::Ack(u32_at(52)? as i32))),
        2 if length >= 60 => {
            let pid = u32_at(52)?;
            let tgid = u32_at(56)?;
            Ok((pid == tgid && pid != 0).then_some(Event::Exec(pid)))
        }
        _ => Ok(None),
    }
}

struct Stat {
    start: u64,
    parent: u32,
    comm: String,
}
fn stat(path: &Path) -> io::Result<Stat> {
    let s = fs::read_to_string(path.join("stat"))?;
    let begin = s.find('(').ok_or(io::ErrorKind::InvalidData)?;
    let end = s.rfind(')').ok_or(io::ErrorKind::InvalidData)?;
    let f: Vec<_> = s
        .get(end + 1..)
        .ok_or(io::ErrorKind::InvalidData)?
        .split_whitespace()
        .collect();
    if f.first().is_none_or(|v| matches!(*v, "Z" | "X"))
        || f.get(6)
            .and_then(|v| v.parse::<u64>().ok())
            .is_some_and(|v| v & 0x200000 != 0)
    {
        return Err(io::ErrorKind::NotFound.into());
    }
    Ok(Stat {
        start: f
            .get(19)
            .and_then(|v| v.parse().ok())
            .ok_or(io::ErrorKind::InvalidData)?,
        parent: f
            .get(1)
            .and_then(|v| v.parse().ok())
            .ok_or(io::ErrorKind::InvalidData)?,
        comm: s
            .get(begin + 1..end)
            .ok_or(io::ErrorKind::InvalidData)?
            .into(),
    })
}
fn loader(s: &str) -> bool {
    matches!(
        s.to_ascii_lowercase().as_str(),
        "wine" | "wine64" | "wine-preloader" | "wine64-preloader"
    )
}
fn launcher(s: &str) -> bool {
    let s = s.to_ascii_lowercase();
    [
        "lutris",
        "portproton",
        "portwine",
        "proton",
        "umu-run",
        "steam",
    ]
    .iter()
    .any(|v| s.contains(v))
}
fn parent_hint(root: &Path, mut pid: u32, uid: u32) -> bool {
    for _ in 0..6 {
        if pid <= 1 {
            break;
        }
        let p = root.join(pid.to_string());
        if fs::metadata(&p).is_err_and(|_| true) {
            break;
        }
        if fs::metadata(&p).is_ok_and(|m| m.uid() != uid) {
            break;
        }
        let Ok(s) = stat(&p) else {
            break;
        };
        if launcher(&s.comm) {
            return true;
        }
        // Scripts often have bash/python as comm; inspect only their first two arguments.
        if matches!(s.comm.as_str(), "bash" | "sh" | "python" | "python3") {
            if let Ok(cmd) = fs::read(p.join("cmdline")) {
                if cmd
                    .split(|b| *b == 0)
                    .take(2)
                    .any(|a| std::str::from_utf8(a).is_ok_and(launcher))
                {
                    return true;
                }
            }
        }
        if s.parent == pid {
            break;
        }
        pid = s.parent;
    }
    false
}
fn steam_match(scope: &str, env: &[u8]) -> bool {
    let Some(id) = process::scope_id(scope) else {
        return false;
    };
    env.split(|b| *b == 0).any(|v| {
        v.strip_prefix(b"SteamAppId=")
            .or_else(|| v.strip_prefix(b"SteamGameId="))
            .is_some_and(|v| v == id.as_bytes())
    })
}
// Distinguish an exited process from an unreadable field on a live process.
fn required(path: &Path, field: &str) -> io::Result<Vec<u8>> {
    fs::read(path.join(field)).map_err(|e| {
        if path.join("stat").exists() {
            io::Error::new(io::ErrorKind::InvalidData, format!("{}: {e}", field))
        } else {
            e
        }
    })
}
fn graphics(path: &Path) -> bool {
    use std::io::Read;
    let mut buf = Vec::new();
    if let Ok(f) = fs::File::open(path.join("maps")) {
        let _ = f.take(4 * 1024 * 1024).read_to_end(&mut buf);
    }
    let text = String::from_utf8_lossy(&buf).to_ascii_lowercase();
    ["dxvk", "vkd3d", "libvulkan.so", "libglx.so", "libopengl.so"]
        .iter()
        .any(|s| text.contains(s))
}

pub struct Inventory {
    root: PathBuf,
    uid: u32,
    pub cache: Cache,
    pending: BTreeMap<u32, (Identity, Instant, u8)>,
    complete: bool,
    unresolved: BTreeMap<u32, (Identity, Evidence)>,
}
impl Default for Inventory {
    fn default() -> Self {
        Self::new(PathBuf::from("/proc"), unsafe { libc::geteuid() })
    }
}
impl Inventory {
    pub fn new(root: PathBuf, uid: u32) -> Self {
        Self {
            root,
            uid,
            cache: Cache::default(),
            pending: BTreeMap::new(),
            complete: true,
            unresolved: BTreeMap::new(),
        }
    }
    fn identity(&self, pid: u32) -> io::Result<(Identity, Stat, PathBuf)> {
        let p = self.root.join(pid.to_string());
        if fs::metadata(&p)?.uid() != self.uid {
            return Err(io::ErrorKind::NotFound.into());
        }
        let s = stat(&p)?;
        let m = fs::metadata(p.join("exe"))?;
        Ok((
            Identity {
                pid,
                start: s.start,
                dev: m.dev(),
                ino: m.ino(),
            },
            s,
            p,
        ))
    }
    pub fn exec(&mut self, pid: u32) -> io::Result<()> {
        self.cache.exec(pid);
        self.pending.remove(&pid);
        self.unresolved.remove(&pid);
        self.refresh(pid).map(|_| ())
    }
    fn refresh(&mut self, pid: u32) -> io::Result<Option<Identity>> {
        let (id, s, p) = self.identity(pid)?;
        if let Some(cached) = self.cache.get(id) {
            // A missed exec may reuse the same Wine loader inode with a new
            // Windows executable. Check its argument during reconciliation.
            let wine_path = cached.path.to_ascii_lowercase().ends_with(".exe")
                && fs::read_link(p.join("exe"))?
                    .file_name()
                    .and_then(|n| n.to_str())
                    .is_some_and(loader);
            if !wine_path
                || process::wine_executable(&required(&p, "cmdline")?).as_deref()
                    == Some(cached.path.as_str())
            {
                return Ok(Some(id));
            }
        }
        self.cache.exec(pid);
        self.pending.remove(&pid);
        let exe = fs::read_link(p.join("exe"))?;
        let mut path = exe
            .to_string_lossy()
            .trim_end_matches(" (deleted)")
            .to_owned();
        let mut name = Path::new(&path)
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or(&s.comm)
            .to_owned();
        let mut runtime = loader(&name);
        if runtime {
            if let Some(arg) = process::wine_executable(&required(&p, "cmdline")?) {
                name = arg.rsplit(['/', '\\']).next().unwrap_or(&arg).into();
                path = arg;
            } else {
                return Ok(None);
            }
        }
        let candidate = !process::helper(&name) && plausible(&path, &name);
        let mut e = Evidence {
            name,
            path,
            launcher: false,
            runtime,
            steam: false,
            graphics: false,
        };
        if candidate {
            e.launcher = parent_hint(&self.root, s.parent, self.uid);
            let scope = fs::read_to_string(p.join("cgroup")).unwrap_or_default();
            // Read only once per executable identity; retain booleans, never environment values.
            if process::scope_id(&scope).is_some() || runtime || e.launcher {
                let env = required(&p, "environ")?;
                e.steam = steam_match(&scope, &env);
                runtime |= env.split(|b| *b == 0).any(|v| {
                    v.starts_with(b"WINEPREFIX=")
                        || v.starts_with(b"PROTONPATH=")
                        || v.starts_with(b"STEAM_COMPAT_DATA_PATH=")
                });
                e.runtime = runtime;
            }
            if needs_graphics(&e) {
                e.graphics = graphics(&p);
                if !e.graphics {
                    self.pending
                        .insert(pid, (id, Instant::now() + Duration::from_millis(300), 0));
                }
            }
        }
        self.cache.insert(id, e);
        Ok(Some(id))
    }
    pub fn reconcile(&mut self) -> io::Result<()> {
        let mut live = BTreeSet::new();
        let old_unresolved = std::mem::take(&mut self.unresolved);
        self.complete = true;
        for entry in fs::read_dir(&self.root)? {
            let entry = entry?;
            let Some(pid) = entry
                .file_name()
                .to_str()
                .and_then(|s| s.parse::<u32>().ok())
            else {
                continue;
            };
            let previous = self
                .cache
                .0
                .get(&pid)
                .or_else(|| old_unresolved.get(&pid))
                .cloned();
            // A missed exec may reuse the same inode and start time. Refresh
            // plausible candidates at reconciliation, never all environments.
            if self
                .cache
                .0
                .get(&pid)
                .is_some_and(|(_, e)| !process::helper(&e.name) && plausible(&e.path, &e.name))
            {
                self.cache.exec(pid);
            }
            match self.refresh(pid) {
                Ok(Some(id)) => {
                    live.insert(pid);
                    // Once the short retry sequence is exhausted, keep checking
                    // eligible candidates on reconciliation using cached evidence.
                    if !self.pending.contains_key(&pid) {
                        if let Some((cached_id, e)) = self.cache.0.get_mut(&pid) {
                            if *cached_id == id
                                && !e.graphics
                                && needs_graphics(e)
                                && !process::helper(&e.name)
                                && plausible(&e.path, &e.name)
                                && graphics(&self.root.join(pid.to_string()))
                            {
                                e.graphics = true;
                            }
                        }
                    }
                }
                Ok(None) => (),
                Err(e)
                    if matches!(
                        e.kind(),
                        io::ErrorKind::InvalidData | io::ErrorKind::PermissionDenied
                    ) =>
                {
                    self.complete = false;
                    self.remove(pid);
                    if let Some((id, evidence)) = previous {
                        let same = match self.identity(pid) {
                            Ok((now, _, _)) => now == id,
                            Err(e) => matches!(
                                e.kind(),
                                io::ErrorKind::PermissionDenied | io::ErrorKind::InvalidData
                            ),
                        };
                        if same {
                            self.unresolved.insert(pid, (id, evidence));
                        }
                    }
                }
                Err(e)
                    if e.kind() == io::ErrorKind::NotFound
                        || e.raw_os_error() == Some(libc::ESRCH) =>
                {
                    self.remove(pid);
                }
                Err(e) => return Err(e),
            }
        }
        self.cache.retain(&live);
        self.pending.retain(|pid, _| live.contains(pid));
        Ok(())
    }
    pub fn complete(&self) -> bool {
        self.complete
    }
    // Unknown new processes do not hold the current mode indefinitely.
    // Previously observed relevant processes stay uncertain until resolved or exited.
    pub fn uncertain_mode(&self, settings: &Settings, automatic: bool) -> Mode {
        classify_iter(
            self.unresolved.values().map(|(_, evidence)| evidence),
            settings,
            automatic,
        )
    }
    pub fn retry(&mut self, now: Instant) -> bool {
        let mut changed = false;
        let due: Vec<_> = self
            .pending
            .iter()
            .filter(|(_, (_, at, _))| *at <= now)
            .map(|(p, v)| (*p, *v))
            .collect();
        for (pid, (id, _, attempt)) in due {
            self.pending.remove(&pid);
            if !self
                .identity(pid)
                .is_ok_and(|(current, _, _)| current == id)
            {
                continue;
            }
            let path = self.root.join(pid.to_string());
            if graphics(&path) {
                if let Some((_, e)) = self.cache.0.get_mut(&pid) {
                    e.graphics = true;
                    changed = true;
                }
            } else if attempt < 2 {
                let delay = if attempt == 0 { 900 } else { 2000 };
                self.pending
                    .insert(pid, (id, now + Duration::from_millis(delay), attempt + 1));
            }
        }
        changed
    }
    pub fn next_retry(&self) -> Option<Instant> {
        self.pending.values().map(|(_, at, _)| *at).min()
    }
    pub fn current(&self, id: Identity) -> bool {
        self.identity(id.pid).is_ok_and(|(now, _, _)| now == id)
    }
    pub fn remove(&mut self, pid: u32) {
        self.cache.exec(pid);
        self.pending.remove(&pid);
        self.unresolved.remove(&pid);
    }
    pub fn mode(&self, settings: &Settings, automatic: bool) -> Mode {
        classify_iter(self.cache.evidence(), settings, automatic)
    }
    pub fn reason(&self, mode: Mode, settings: &Settings, automatic: bool) -> &'static str {
        if self.mode(settings, automatic) != mode {
            return "exit delay";
        }
        match mode {
            Mode::Game
                if self
                    .cache
                    .evidence()
                    .any(|e| settings.games.contains(&e.name)) =>
            {
                "manual game"
            }
            Mode::Game => match self
                .cache
                .evidence()
                .find(|e| automatic && game(e, settings.steam))
            {
                Some(e) if settings.steam && e.steam => "Steam cgroup and matching App ID",
                Some(e) if e.launcher => "launcher ancestry and graphics",
                _ => "runtime and graphics",
            },
            Mode::Work => "enabled work application",
            Mode::Desktop if !self.complete => "no match; some process data unavailable",
            Mode::Desktop => "no matching game or work",
        }
    }
    pub fn relevant(&self, pid: u32, settings: &Settings, automatic: bool) -> bool {
        self.cache.0.get(&pid).is_some_and(|(_, e)| {
            settings.games.contains(&e.name)
                || (settings.work_enabled && settings.work.contains(&e.name))
                || (automatic && game(e, settings.steam))
        })
    }
    pub fn tracked(&self, settings: &Settings, automatic: bool) -> Vec<Identity> {
        self.cache
            .0
            .values()
            .chain(self.unresolved.values())
            .filter(|(_, e)| {
                settings.games.contains(&e.name)
                    || (settings.work_enabled && settings.work.contains(&e.name))
                    || (automatic && game(e, settings.steam))
            })
            .map(|(id, _)| *id)
            .collect()
    }
}
