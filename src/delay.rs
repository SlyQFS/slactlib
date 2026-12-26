//! The GAME exit delay is stored separately from the legacy settings.
use crate::config;
use anyhow::{bail, Context, Result};
use std::{
    ffi::CString,
    fs::{File, OpenOptions, Permissions},
    io::{self, Read, Write},
    os::{
        fd::{AsRawFd, FromRawFd},
        unix::fs::{MetadataExt, OpenOptionsExt, PermissionsExt},
    },
    path::Path,
    sync::atomic::{AtomicU64, Ordering},
};

pub const DEFAULT_SECONDS: u8 = 2;
pub const MAX_SECONDS: u8 = 10;

fn parse(value: &str) -> Result<u8> {
    if value.is_empty() || !value.bytes().all(|b| b.is_ascii_digit()) {
        bail!("Нужно целое число от 0 до 10");
    }
    let seconds: u8 = value.parse().context("Нужно целое число от 0 до 10")?;
    if seconds > MAX_SECONDS {
        bail!("Задержка должна быть от 0 до 10 с");
    }
    Ok(seconds)
}

fn open_dir(dir: &Path) -> io::Result<File> {
    let file = OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_DIRECTORY | libc::O_NOFOLLOW | libc::O_CLOEXEC)
        .open(dir)?;
    let meta = file.metadata()?;
    if meta.uid() != unsafe { libc::geteuid() } || meta.mode() & 0o022 != 0 {
        return Err(io::ErrorKind::PermissionDenied.into());
    }
    Ok(file)
}

fn read_from(parent: &File) -> Result<u8> {
    let fd = unsafe {
        libc::openat(
            parent.as_raw_fd(),
            c"game-delay".as_ptr(),
            libc::O_RDONLY | libc::O_NOFOLLOW | libc::O_CLOEXEC | libc::O_NONBLOCK,
        )
    };
    if fd < 0 {
        let error = io::Error::last_os_error();
        return if error.kind() == io::ErrorKind::NotFound {
            Ok(DEFAULT_SECONDS)
        } else {
            Err(error.into())
        };
    }
    let file = unsafe { File::from_raw_fd(fd) };
    let meta = file.metadata()?;
    if !meta.is_file()
        || meta.uid() != unsafe { libc::geteuid() }
        || meta.nlink() != 1
        || meta.mode() & 0o077 != 0
    {
        bail!("Небезопасный файл game-delay");
    }
    let mut bytes = Vec::new();
    file.take(16).read_to_end(&mut bytes)?;
    if bytes.len() == 16 {
        bail!("Некорректный файл game-delay");
    }
    let value = std::str::from_utf8(&bytes).context("Некорректный файл game-delay")?;
    parse(value.strip_suffix('\n').unwrap_or(value)).context("Некорректный файл game-delay")
}

fn load_at(dir: &Path) -> Result<u8> {
    match open_dir(dir) {
        Ok(parent) => read_from(&parent),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(DEFAULT_SECONDS),
        Err(e) => Err(e.into()),
    }
}

fn set_at(dir: &Path, seconds: u8) -> Result<()> {
    if seconds > MAX_SECONDS {
        bail!("Задержка должна быть от 0 до 10 с");
    }
    let _lock = config::Lock::acquire(dir)
        .context("Перед изменением задержки остановите slactlib-watch")?;
    let parent = open_dir(dir)?;
    // Refuse to replace an unexpected or unsafe existing file.
    read_from(&parent)?;
    static NEXT_TEMP: AtomicU64 = AtomicU64::new(0);
    let (temp, mut file) = (0..128)
        .find_map(|_| {
            let name = CString::new(format!(
                ".game-delay-{}-{}.tmp",
                std::process::id(),
                NEXT_TEMP.fetch_add(1, Ordering::Relaxed)
            ))
            .expect("generated name has no NUL");
            let fd = unsafe {
                libc::openat(
                    parent.as_raw_fd(),
                    name.as_ptr(),
                    libc::O_WRONLY
                        | libc::O_CREAT
                        | libc::O_EXCL
                        | libc::O_NOFOLLOW
                        | libc::O_CLOEXEC,
                    0o600,
                )
            };
            if fd >= 0 {
                Some(Ok((name, unsafe { File::from_raw_fd(fd) })))
            } else {
                let error = io::Error::last_os_error();
                (error.kind() != io::ErrorKind::AlreadyExists).then_some(Err(error))
            }
        })
        .context("Не удалось создать временный файл game-delay")??;
    let result = (|| -> Result<()> {
        file.set_permissions(Permissions::from_mode(0o600))?;
        writeln!(file, "{seconds}")?;
        file.sync_all()?;
        if unsafe {
            libc::renameat(
                parent.as_raw_fd(),
                temp.as_ptr(),
                parent.as_raw_fd(),
                c"game-delay".as_ptr(),
            )
        } != 0
        {
            return Err(io::Error::last_os_error().into());
        }
        parent.sync_all()?;
        Ok(())
    })();
    if result.is_err() {
        unsafe { libc::unlinkat(parent.as_raw_fd(), temp.as_ptr(), 0) };
    }
    result
}

pub fn load() -> Result<u8> {
    load_at(&config::directory()?)
}

pub fn run(args: &[String]) -> Result<()> {
    match args {
        [] => println!("GAME exit delay: {} s", load()?),
        [value] => {
            let seconds = parse(value)?;
            set_at(&config::directory()?, seconds)?;
            println!("GAME exit delay: {seconds} s");
        }
        _ => bail!("Usage: slactlib delay [0..10]"),
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{
        fs,
        os::unix::fs::{symlink, MetadataExt},
        path::PathBuf,
    };

    fn root() -> PathBuf {
        std::env::temp_dir().join(format!("slactlib-delay-{}", crate::backup::nonce()))
    }

    #[test]
    fn accepts_only_seconds_in_range() {
        for seconds in 0..=MAX_SECONDS {
            assert_eq!(parse(&seconds.to_string()).unwrap(), seconds);
        }
        for invalid in ["", "-1", "+2", "11", "2.5", " 2", "999999999999"] {
            assert!(parse(invalid).is_err(), "{invalid:?}");
        }
    }

    #[test]
    fn cli_uses_isolated_xdg() {
        const CHILD_ROOT: &str = "SLACTLIB_DELAY_TEST_ROOT";
        if let Some(root) = std::env::var_os(CHILD_ROOT) {
            let root = Path::new(&root);
            assert!(root.starts_with(std::env::temp_dir()));
            let dir = root.join("config/lact-profile-wizard");
            assert_eq!(config::directory().unwrap(), dir);
            run(&[]).unwrap();
            assert!(run(&["11".into()]).is_err());
            assert!(!dir.exists());
            run(&["0".into()]).unwrap();
            assert_eq!(load().unwrap(), 0);
            run(&["10".into()]).unwrap();
            assert_eq!(load().unwrap(), 10);
            return;
        }
        let root = root();
        fs::create_dir(&root).unwrap();
        let output = std::process::Command::new(std::env::current_exe().unwrap())
            .args(["--exact", "delay::tests::cli_uses_isolated_xdg"])
            .env(CHILD_ROOT, &root)
            .env("XDG_CONFIG_HOME", root.join("config"))
            .env("XDG_STATE_HOME", root.join("state"))
            .env("XDG_RUNTIME_DIR", root.join("run"))
            .output()
            .unwrap();
        fs::remove_dir_all(root).unwrap();
        assert!(
            output.status.success(),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
    }

    #[test]
    fn read_is_non_creating_and_writes_are_private_and_locked() {
        let dir = root();
        assert_eq!(load_at(&dir).unwrap(), 2);
        assert!(!dir.exists());
        set_at(&dir, 0).unwrap();
        assert_eq!(load_at(&dir).unwrap(), 0);
        assert_eq!(
            fs::metadata(dir.join("game-delay")).unwrap().mode() & 0o777,
            0o600
        );
        let lock = crate::config::Lock::acquire(&dir).unwrap();
        assert!(set_at(&dir, 10).is_err());
        assert_eq!(load_at(&dir).unwrap(), 0);
        drop(lock);
        set_at(&dir, 10).unwrap();
        assert!(set_at(&dir, 11).is_err());
        assert_eq!(load_at(&dir).unwrap(), 10);
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn invalid_or_linked_state_is_rejected_without_overwriting() {
        let dir = root();
        set_at(&dir, 3).unwrap();
        fs::write(dir.join("game-delay"), b"garbage").unwrap();
        assert!(load_at(&dir).is_err());
        assert!(set_at(&dir, 4).is_err());
        fs::remove_file(dir.join("game-delay")).unwrap();
        let target = dir.join("other");
        fs::write(&target, b"7\n").unwrap();
        symlink(&target, dir.join("game-delay")).unwrap();
        assert!(load_at(&dir).is_err());
        assert!(set_at(&dir, 4).is_err());
        assert_eq!(fs::read(target).unwrap(), b"7\n");
        fs::remove_dir_all(dir).unwrap();
    }
}
