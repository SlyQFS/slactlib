use crate::policy::Mode;
use anyhow::{bail, Context, Result};
use serde::{Deserialize, Serialize};
use std::{
    collections::BTreeMap,
    ffi::CString,
    fs::{self, File, OpenOptions},
    io::{Read, Write},
    os::{
        fd::{AsRawFd, FromRawFd},
        unix::fs::{DirBuilderExt, MetadataExt, OpenOptionsExt, PermissionsExt},
    },
    path::{Path, PathBuf},
};

#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct Settings {
    pub games: Vec<String>,
    pub work: Vec<String>,
    pub work_enabled: bool,
    pub steam: bool,
    pub fingerprints: BTreeMap<String, String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mappings: Option<ProfileMappings>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub exclusive_approval: Option<ExclusiveApproval>,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct ExclusiveApproval {
    pub profile: String,
    pub original_hash: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pending_hash: Option<String>,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum DesktopTarget {
    Follow,
    Named(String),
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct ProfileMappings {
    pub desktop: DesktopTarget,
    pub game: String,
    pub work: Option<String>,
}

impl Settings {
    pub fn effective_mappings(&self) -> ProfileMappings {
        self.mappings.clone().unwrap_or(ProfileMappings {
            desktop: DesktopTarget::Named("DESKTOP".into()),
            game: "GAME".into(),
            work: Some("WORK".into()),
        })
    }

    pub fn target(&self, mode: Mode) -> Option<&str> {
        match (mode, &self.mappings) {
            (Mode::Desktop, None) => Some("DESKTOP"),
            (Mode::Game, None) => Some("GAME"),
            (Mode::Work, None) => self.work_enabled.then_some("WORK"),
            (Mode::Desktop, Some(m)) => match &m.desktop {
                DesktopTarget::Follow => None,
                DesktopTarget::Named(n) => Some(n),
            },
            (Mode::Game, Some(m)) => Some(&m.game),
            (Mode::Work, Some(m)) if self.work_enabled => m.work.as_deref(),
            (Mode::Work, Some(_)) => None,
        }
    }

    pub fn validate_mappings(&self) -> Result<()> {
        let m = self.effective_mappings();
        if let Some(approval) = &self.exclusive_approval {
            let hash_ok = |s: &str| {
                s.len() == 64
                    && s.bytes()
                        .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
            };
            if m.desktop != DesktopTarget::Follow
                || m.game != approval.profile
                || !hash_ok(&approval.original_hash)
                || approval
                    .pending_hash
                    .as_deref()
                    .is_some_and(|h| !hash_ok(h))
                || !self
                    .fingerprints
                    .get(&approval.profile)
                    .is_some_and(|h| hash_ok(h))
            {
                bail!("Pending exclusive approval must retain its Gaming mapping and fingerprint; restore it first");
            }
        }
        let mut names = std::collections::BTreeSet::new();
        for name in [
            match &m.desktop {
                DesktopTarget::Follow => None,
                DesktopTarget::Named(n) => Some(n.as_str()),
            },
            Some(m.game.as_str()),
            m.work.as_deref(),
        ]
        .into_iter()
        .flatten()
        {
            if name.trim().is_empty() || name.len() > 256 || name.chars().any(|c| c.is_control() ||
                matches!(c, '\u{200b}'..='\u{200f}' | '\u{2028}'..='\u{202e}' | '\u{2060}'..='\u{206f}' | '\u{feff}')) {
                bail!("Invalid LACT profile name");
            }
        }
        for mode in [Mode::Desktop, Mode::Game, Mode::Work] {
            if mode == Mode::Work && self.work_enabled && m.work.is_none() {
                bail!("WORK needs a profile");
            }
            if let Some(name) = self.target(mode) {
                if !names.insert(name) {
                    bail!("Active roles must use different LACT profiles");
                }
            }
        }
        Ok(())
    }
}

pub fn directory() -> Result<PathBuf> {
    let base = std::env::var_os("XDG_CONFIG_HOME")
        .filter(|p| !p.is_empty())
        .map(PathBuf::from)
        .or_else(|| std::env::var_os("HOME").map(|p| PathBuf::from(p).join(".config")))
        .context("Не задан HOME")?;
    if !base.is_absolute() {
        bail!("XDG_CONFIG_HOME должен быть абсолютным");
    }
    Ok(base.join("lact-profile-wizard"))
}

pub fn load(dir: &Path) -> Result<Settings> {
    let read = || -> std::io::Result<Settings> {
        let parent = open_dir(dir, false)?;
        let file = open_at(&parent, "config.json", libc::O_RDONLY | libc::O_NONBLOCK, 0)?;
        check_file(&file)?;
        let mut bytes = Vec::new();
        file.take(1024 * 1024 + 1).read_to_end(&mut bytes)?;
        if bytes.len() > 1024 * 1024 {
            return Err(std::io::ErrorKind::InvalidData.into());
        }
        serde_json::from_slice(&bytes)
            .map_err(|e| std::io::Error::new(std::io::ErrorKind::InvalidData, e))
    };
    match read() {
        Ok(settings) => {
            settings.validate_mappings()?;
            Ok(settings)
        }
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(Settings {
            steam: true,
            ..Settings::default()
        }),
        Err(e) => Err(e.into()),
    }
}

fn open_dir(dir: &Path, create: bool) -> std::io::Result<File> {
    if create {
        fs::DirBuilder::new()
            .recursive(true)
            .mode(0o700)
            .create(dir)?;
    }
    let file = OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_DIRECTORY | libc::O_NOFOLLOW | libc::O_CLOEXEC)
        .open(dir)?;
    let m = file.metadata()?;
    if m.uid() != unsafe { libc::geteuid() } || m.mode() & 0o022 != 0 {
        return Err(std::io::ErrorKind::PermissionDenied.into());
    }
    Ok(file)
}
fn open_at(dir: &File, name: &str, flags: i32, mode: libc::mode_t) -> std::io::Result<File> {
    let name = CString::new(name).map_err(|_| std::io::ErrorKind::InvalidInput)?;
    let fd = unsafe {
        libc::openat(
            dir.as_raw_fd(),
            name.as_ptr(),
            flags | libc::O_NOFOLLOW | libc::O_CLOEXEC,
            mode,
        )
    };
    if fd < 0 {
        Err(std::io::Error::last_os_error())
    } else {
        Ok(unsafe { File::from_raw_fd(fd) })
    }
}
fn check_file(file: &File) -> std::io::Result<()> {
    let m = file.metadata()?;
    if !m.is_file()
        || m.uid() != unsafe { libc::geteuid() }
        || m.nlink() != 1
        || m.mode() & 0o022 != 0
    {
        return Err(std::io::ErrorKind::PermissionDenied.into());
    }
    Ok(())
}

pub fn save(dir: &Path, settings: &Settings) -> Result<()> {
    settings.validate_mappings()?;
    let parent = open_dir(dir, true)?;
    let temp = CString::new(format!(".config-{}.tmp", std::process::id()))?;
    let temp_name = temp.to_str()?;
    let mut file = open_at(
        &parent,
        temp_name,
        libc::O_WRONLY | libc::O_CREAT | libc::O_EXCL,
        0o600,
    )?;
    let result = (|| -> Result<()> {
        serde_json::to_writer_pretty(&mut file, settings)?;
        file.write_all(b"\n")?;
        file.sync_all()?;
        let rc = unsafe {
            libc::renameat(
                parent.as_raw_fd(),
                temp.as_ptr(),
                parent.as_raw_fd(),
                c"config.json".as_ptr(),
            )
        };
        if rc != 0 {
            return Err(std::io::Error::last_os_error().into());
        }
        parent.sync_all()?;
        Ok(())
    })();
    if result.is_err() {
        unsafe {
            libc::unlinkat(parent.as_raw_fd(), temp.as_ptr(), 0);
        }
    }
    result
}

pub struct Lock(File);
impl Lock {
    pub fn acquire(dir: &Path) -> Result<Self> {
        let parent = open_dir(dir, true)?;
        let file = open_at(
            &parent,
            "instance.lock",
            libc::O_RDWR | libc::O_CREAT | libc::O_NONBLOCK,
            0o600,
        )?;
        check_file(&file)?;
        file.set_permissions(fs::Permissions::from_mode(0o600))?;
        let rc = unsafe { libc::flock(file.as_raw_fd(), libc::LOCK_EX | libc::LOCK_NB) };
        if rc != 0 {
            bail!("Другой экземпляр уже работает");
        }
        Ok(Self(file))
    }
}
impl Drop for Lock {
    fn drop(&mut self) {
        unsafe {
            libc::flock(self.0.as_raw_fd(), libc::LOCK_UN);
        }
    }
}
