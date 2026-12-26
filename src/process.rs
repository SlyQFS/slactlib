use crate::policy::Mode;
use std::{
    fs,
    io::{self, Read},
    os::unix::fs::MetadataExt,
    path::Path,
};

#[derive(Clone, Debug)]
pub struct Process {
    pub pid: u32,
    pub start: u64,
    pub name: String,
    pub executable: Option<String>,
    pub steam: Option<String>,
    pub steam_game: Option<String>,
    pub scope: String,
}

fn wine_loader(name: &str) -> bool {
    matches!(
        name.to_ascii_lowercase().as_str(),
        "wine" | "wine64" | "wine-preloader" | "wine64-preloader"
    )
}

pub(crate) fn helper(name: &str) -> bool {
    let n = name.to_ascii_lowercase();
    let stem = n.strip_suffix(".exe").unwrap_or(&n);
    matches!(
        stem,
        "update"
            | "uninstaller"
            | "uninstall"
            | "7z"
            | "7za"
            | "7zr"
            | "vc_redist.x64"
            | "vc_redist.x86"
            | "vcredist_x64"
            | "vcredist_x86"
            | "qtwebengineprocess"
            | "msedgewebview2"
            | "unrealcefsubprocess"
            | "cefsharp.browsersubprocess"
            | "fossilize_replay"
            | "fossilize_replay64"
            | "xalia"
    ) || [
        "steam",
        "pressure-vessel",
        "wineserver",
        "winedevice",
        "wine",
        "services",
        "svchost",
        "explorer",
        "epicwebhelper",
        "proton",
        "pv-",
        "srt-",
        "python",
        "gameoverlayui",
        "bwrap",
        "reaper",
        "sniper",
        "soldier",
        "scout",
    ]
    .iter()
    .any(|prefix| stem.starts_with(prefix))
        || [
            "helper",
            "launcher",
            "monitor",
            "bootstrap",
            "crash",
            "updater",
        ]
        .iter()
        .any(|part| stem.contains(part))
}

fn valid_id(id: &str) -> bool {
    !id.is_empty()
        && id.bytes().all(|b| b.is_ascii_digit())
        && id.parse::<u64>().is_ok_and(|n| n != 0)
}

pub(crate) fn scope_id(scope: &str) -> Option<&str> {
    scope
        .lines()
        .filter_map(|line| line.rsplit('/').next())
        .find_map(|part| {
            let body = part.strip_prefix("app-steam-app")?.strip_suffix(".scope")?;
            let (id, pid) = body.split_once('-')?;
            (valid_id(id)
                && pid.bytes().all(|b| b.is_ascii_digit())
                && pid.parse::<u32>().is_ok_and(|n| n != 0))
            .then_some(id)
        })
}

fn matching_scope(p: &Process) -> bool {
    scope_id(&p.scope).is_some_and(|id| {
        [p.steam.as_deref(), p.steam_game.as_deref()]
            .into_iter()
            .flatten()
            .any(|value| valid_id(value) && value == id)
    })
}

pub(crate) fn compatibility_tool_path(parts: &[&str]) -> bool {
    parts.contains(&"compatibilitytools.d")
        || parts.windows(3).any(|p| {
            p[0] == "steamapps"
                && p[1] == "common"
                && (p[2] == "proton"
                    || p[2].starts_with("proton ")
                    || p[2].starts_with("proton-")
                    || p[2].starts_with("ge-proton"))
        })
}

fn game_path(path: &str, name: &str) -> bool {
    let normalized = path.replace('\\', "/").to_ascii_lowercase();
    let parts: Vec<_> = normalized.split('/').collect();
    if parts.last().copied() != Some(&*name.to_ascii_lowercase())
        || compatibility_tool_path(&parts)
        || parts.iter().any(|p| {
            p.contains("steamlinuxruntime")
                || p.contains("pressure-vessel")
                || *p == "proton"
                || *p == "windows"
                || *p == "system32"
                || *p == "syswow64"
                || *p == "steamworks shared"
        })
    {
        return false;
    }
    let in_common = parts.windows(2).enumerate().any(|(i, pair)| {
        pair == ["steamapps", "common"] && parts.len() >= i + 4 && !parts[i + 2].is_empty()
    });
    let wine_drive = normalized.ends_with(".exe")
        && normalized.as_bytes().get(1) == Some(&b':')
        && normalized
            .as_bytes()
            .first()
            .is_some_and(u8::is_ascii_alphabetic)
        && normalized.as_bytes().get(2) == Some(&b'/')
        && parts.len() >= 3;
    (normalized.starts_with('/') && in_common) || wine_drive
}

pub fn classify(procs: &[Process], games: &[String], work: &[String], steam: bool) -> Mode {
    if procs.iter().any(|p| {
        games.contains(&p.name)
            || (steam
                && !helper(&p.name)
                && matching_scope(p)
                && p.executable
                    .as_deref()
                    .is_some_and(|path| game_path(path, &p.name)))
    }) {
        Mode::Game
    } else if procs.iter().any(|p| work.contains(&p.name)) {
        Mode::Work
    } else {
        Mode::Desktop
    }
}

// Read only the executable argument, never retain the full command line.
pub fn wine_executable(cmdline: &[u8]) -> Option<String> {
    let mut args = cmdline.split(|b| *b == 0).filter(|s| !s.is_empty());
    let first = std::str::from_utf8(args.next()?).ok()?;
    let basename = |s: &str| s.rsplit(['/', '\\']).next().unwrap_or("").to_owned();
    let arg = if wine_loader(&basename(first)) {
        std::str::from_utf8(args.next()?).ok()?
    } else {
        first
    };
    arg.to_ascii_lowercase()
        .ends_with(".exe")
        .then(|| arg.to_owned())
}

fn vanished(e: &io::Error) -> bool {
    e.kind() == io::ErrorKind::NotFound || e.raw_os_error() == Some(libc::ESRCH)
}

// A missing proc file can also mean the process exited between reads.
fn gone(path: &Path, error: &io::Error) -> bool {
    vanished(error) && fs::metadata(path.join("stat")).is_err_and(|e| vanished(&e))
}

pub fn scan() -> io::Result<Vec<Process>> {
    scan_at(Path::new("/proc"))
}

pub fn scan_for(manual: &[String], steam: bool) -> io::Result<Vec<Process>> {
    scan_at_with(Path::new("/proc"), manual, steam, |path| {
        fs::read_link(path)
    })
}

pub fn scan_at(root: &Path) -> io::Result<Vec<Process>> {
    scan_at_with(root, &[], true, |path| fs::read_link(path))
}

fn field_error(pid: u32, field: &str, error: io::Error) -> io::Error {
    io::Error::new(error.kind(), format!("PID {pid}, {field}: {error}"))
}

// Read only argv[0]; the rest of the command line is never inspected here.
fn argv0(path: &Path) -> io::Result<String> {
    let mut file = fs::File::open(path)?;
    let mut bytes = Vec::new();
    let mut byte = [0];
    while bytes.len() < 4096 {
        if file.read(&mut byte)? == 0 || byte[0] == 0 {
            return String::from_utf8(bytes).map_err(|_| io::ErrorKind::InvalidData.into());
        }
        bytes.push(byte[0]);
    }
    Err(io::ErrorKind::InvalidData.into())
}

fn uncertain_manual(path: &Path, manual: &[String]) -> bool {
    if manual.is_empty() {
        return false;
    }
    let comm = fs::read_to_string(path.join("comm")).ok();
    let arg = argv0(&path.join("cmdline")).ok();
    let (Some(comm), Some(arg)) = (comm, arg) else {
        return true;
    };
    let comm = comm.trim_end_matches('\n');
    let base = arg.rsplit(['/', '\\']).next().unwrap_or("");
    if comm.is_empty() || base.is_empty() {
        return true;
    }
    // The selected name may be the Windows executable behind this loader.
    // Inspecting later arguments is deliberately avoided on this path.
    if wine_loader(base) || wine_loader(comm) {
        return true;
    }
    // comm can be truncated or changed. A prefix is only compatible evidence,
    // never a verified executable name.
    let compatible = base == comm || (comm.len() >= 14 && base.starts_with(comm));
    !compatible
        || manual.iter().any(|name| {
            name == base || name == comm || (comm.len() >= 14 && name.starts_with(comm))
        })
}

pub fn scan_at_with(
    root: &Path,
    manual: &[String],
    steam_enabled: bool,
    read_exe: impl Fn(&Path) -> io::Result<std::path::PathBuf>,
) -> io::Result<Vec<Process>> {
    let uid = unsafe { libc::geteuid() };
    let mut out = Vec::new();
    for entry in fs::read_dir(root)? {
        let entry = entry?;
        let Some(pid) = entry
            .file_name()
            .to_str()
            .and_then(|s| s.parse::<u32>().ok())
        else {
            continue;
        };
        let path = entry.path();
        let metadata = match fs::metadata(&path) {
            Ok(m) => m,
            Err(e) if vanished(&e) => continue,
            Err(e) => return Err(field_error(pid, "metadata", e)),
        };
        if metadata.uid() != uid {
            continue;
        }
        let stat = match fs::read_to_string(path.join("stat")) {
            Ok(s) => s,
            Err(e) if vanished(&e) => continue,
            Err(e) => return Err(field_error(pid, "stat", e)),
        };
        let invalid = || io::Error::new(io::ErrorKind::InvalidData, "Некорректный /proc stat");
        let end = stat.rfind(')').ok_or_else(invalid)?;
        let begin = stat.find('(').ok_or_else(invalid)?;
        let start = stat
            .get(end + 1..)
            .and_then(|s| s.split_whitespace().nth(19))
            .and_then(|s| s.parse().ok())
            .ok_or_else(invalid)?;
        let fields: Vec<_> = stat[end + 1..].split_whitespace().collect();
        let no_exe = fields.first().is_some_and(|s| *s == "Z" || *s == "X")
            || fields
                .get(6)
                .and_then(|s| s.parse::<u64>().ok())
                .is_some_and(|flags| flags & 0x200000 != 0);
        if no_exe {
            continue;
        }
        let scope = match fs::read_to_string(path.join("cgroup")) {
            Ok(scope) => scope,
            Err(e) if gone(&path, &e) => continue,
            Err(e) => return Err(field_error(pid, "cgroup", e)),
        };
        let exe = match read_exe(&path.join("exe")) {
            Ok(exe) => Some(exe),
            Err(e) if gone(&path, &e) => continue,
            Err(e) if no_exe && vanished(&e) => None,
            Err(e) => {
                if !(steam_enabled && scope_id(&scope).is_some())
                    && !uncertain_manual(&path, manual)
                {
                    continue;
                }
                return Err(field_error(pid, "exe", e));
            }
        };
        let mut executable = exe
            .as_deref()
            .and_then(Path::to_str)
            .map(|s| s.trim_end_matches(" (deleted)").to_owned());
        let mut name = executable
            .as_deref()
            .and_then(|s| Path::new(s).file_name())
            .and_then(|s| s.to_str())
            .unwrap_or(&stat[begin + 1..end])
            .to_owned();
        if wine_loader(&name) {
            let cmd = match fs::read(path.join("cmdline")) {
                Ok(cmd) => cmd,
                Err(e) if gone(&path, &e) => continue,
                Err(e) => return Err(field_error(pid, "cmdline", e)),
            };
            executable = wine_executable(&cmd);
            if let Some(ref wine) = executable {
                name = wine.rsplit(['/', '\\']).next().unwrap_or(wine).to_owned();
            }
        }
        let mut steam = None;
        let mut steam_game = None;
        if steam_enabled && scope_id(&scope).is_some() && !helper(&name) {
            let env = match fs::read(path.join("environ")) {
                Ok(env) => env,
                Err(e) if gone(&path, &e) => continue,
                Err(e) => return Err(field_error(pid, "environ", e)),
            };
            for entry in env.split(|b| *b == 0) {
                let parse = |v: &[u8]| {
                    std::str::from_utf8(v)
                        .ok()
                        .filter(|id| valid_id(id))
                        .map(str::to_owned)
                };
                if let Some(value) = entry.strip_prefix(b"SteamAppId=") {
                    steam = parse(value);
                } else if let Some(value) = entry.strip_prefix(b"SteamGameId=") {
                    steam_game = parse(value);
                }
            }
        }
        out.push(Process {
            pid,
            start,
            name,
            executable,
            steam,
            steam_game,
            scope,
        });
    }
    out.sort_by(|a, b| a.name.cmp(&b.name).then(a.pid.cmp(&b.pid)));
    Ok(out)
}
