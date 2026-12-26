//! Private, single pending native rule. The record contains no profile or hooks.
use anyhow::{bail, Context, Result};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use sha2::{Digest, Sha256};
use std::{
    ffi::CString,
    fs::File,
    io::{self, Read, Write},
    os::unix::{
        ffi::OsStrExt,
        fs::MetadataExt,
        io::{AsRawFd, FromRawFd},
    },
    path::{Component, Path, PathBuf},
    sync::atomic::{AtomicU64, Ordering},
};

const VERSION: u32 = 1;
const MAX_BYTES: usize = 256 * 1024;
const PENDING: &str = "pending.json";

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SavedRule {
    pub profile: String,
    pub rule: Value,
    pub disabled_hash: String,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Envelope {
    version: u32,
    record: SavedRule,
    sha256: String,
}

fn state_home() -> Result<PathBuf> {
    let path = std::env::var_os("XDG_STATE_HOME")
        .filter(|p| !p.is_empty())
        .map(PathBuf::from)
        .or_else(|| std::env::var_os("HOME").map(|p| PathBuf::from(p).join(".local/state")))
        .context("Cannot locate XDG state directory")?;
    if !path.is_absolute() {
        bail!("XDG_STATE_HOME must be absolute");
    }
    Ok(path)
}

fn fd_file(fd: libc::c_int) -> io::Result<File> {
    if fd < 0 {
        Err(io::Error::last_os_error())
    } else {
        // The successful syscall returned a new descriptor.
        Ok(unsafe { File::from_raw_fd(fd) })
    }
}

fn open_at(
    parent: &File,
    name: &std::ffi::OsStr,
    flags: i32,
    mode: libc::mode_t,
) -> io::Result<File> {
    let name = CString::new(name.as_bytes()).map_err(|_| io::ErrorKind::InvalidInput)?;
    fd_file(unsafe {
        libc::openat(
            parent.as_raw_fd(),
            name.as_ptr(),
            flags | libc::O_NOFOLLOW | libc::O_CLOEXEC,
            mode,
        )
    })
}

fn check_dir(file: &File, private: bool) -> Result<()> {
    let m = file.metadata()?;
    if !m.is_dir()
        || m.uid() != unsafe { libc::geteuid() }
        || if private {
            m.mode() & 0o7777 != 0o700
        } else {
            m.mode() & 0o022 != 0
        }
    {
        bail!("Unsafe rule storage directory");
    }
    Ok(())
}

fn child(parent: &File, name: &std::ffi::OsStr, create: bool) -> Result<Option<File>> {
    let c = CString::new(name.as_bytes())?;
    if create {
        let rc = unsafe { libc::mkdirat(parent.as_raw_fd(), c.as_ptr(), 0o700) };
        if rc == 0 {
            parent.sync_all()?;
        } else {
            let e = io::Error::last_os_error();
            if e.kind() != io::ErrorKind::AlreadyExists {
                return Err(e.into());
            }
        }
    }
    match open_at(parent, name, libc::O_RDONLY | libc::O_DIRECTORY, 0) {
        Ok(f) => Ok(Some(f)),
        Err(e) if e.kind() == io::ErrorKind::NotFound && !create => Ok(None),
        Err(e) => Err(e.into()),
    }
}

fn open_root(path: &Path, create: bool) -> Result<Option<File>> {
    if !path.is_absolute() {
        bail!("State directory must be absolute");
    }
    if path.components().any(|c| matches!(c, Component::ParentDir)) {
        bail!("Invalid state directory");
    }
    // Walk from / without following any symlink, including in ancestors.
    let mut dir = File::open("/")?;
    for component in path.components() {
        match component {
            Component::RootDir | Component::CurDir => (),
            Component::Normal(name) => {
                let Some(next) = child(&dir, name, create)? else {
                    return Ok(None);
                };
                dir = next;
            }
            _ => bail!("Invalid state directory"),
        }
    }
    check_dir(&dir, false)?;
    let Some(app) = child(&dir, "slactlib".as_ref(), create)? else {
        return Ok(None);
    };
    check_dir(&app, false)?;
    let Some(root) = child(&app, "exclusive".as_ref(), create)? else {
        return Ok(None);
    };
    check_dir(&root, true)?;
    Ok(Some(root))
}

struct Guard<'a>(&'a File);
impl<'a> Guard<'a> {
    fn lock(file: &'a File, exclusive: bool) -> Result<Self> {
        let op = if exclusive {
            libc::LOCK_EX
        } else {
            libc::LOCK_SH
        };
        if unsafe { libc::flock(file.as_raw_fd(), op) } != 0 {
            return Err(io::Error::last_os_error().into());
        }
        Ok(Self(file))
    }
}
impl Drop for Guard<'_> {
    fn drop(&mut self) {
        unsafe {
            libc::flock(self.0.as_raw_fd(), libc::LOCK_UN);
        }
    }
}

pub(crate) fn validate_rule(rule: &Value, depth: usize) -> bool {
    if depth > 32 {
        return false;
    }
    let Some(obj) = rule.as_object() else {
        return false;
    };
    if obj.keys().any(|k| k != "type" && k != "filter") {
        return false;
    }
    let process = |v: &Value| {
        let Some(p) = v.as_object() else { return false };
        p.keys().all(|k| k == "name" || k == "args")
            && p.get("name").is_some_and(Value::is_string)
            && p.get("args").is_none_or(|a| a.is_null() || a.is_string())
    };
    match obj.get("type").and_then(Value::as_str) {
        Some("process") => obj.get("filter").is_some_and(process),
        // LACT serializes Gamemode(None) with an omitted filter or null.
        Some("gamemode") => obj.get("filter").is_none_or(|v| v.is_null() || process(v)),
        Some("and" | "or") => obj
            .get("filter")
            .and_then(Value::as_array)
            .is_some_and(|items| items.iter().all(|v| validate_rule(v, depth + 1))),
        _ => false,
    }
}

fn validate(record: &SavedRule) -> Result<()> {
    let name = &record.profile;
    if name.trim().is_empty() || name.len() > 256 || name.chars().any(|c| {
        c.is_control() || matches!(c, '\u{200b}'..='\u{200f}' | '\u{2028}'..='\u{202e}' | '\u{2060}'..='\u{206f}' | '\u{feff}')
    }) || record.disabled_hash.len() != 64
        || !record.disabled_hash.bytes().all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
        || !validate_rule(&record.rule, 0)
    {
        bail!("Invalid saved rule");
    }
    Ok(())
}

pub fn with_rule(profile: &Value, rule: &Value) -> Value {
    let mut result = profile.clone();
    let obj = result.as_object_mut().expect("checked profile");
    if rule.is_null() {
        obj.remove("rule");
    } else {
        obj.insert("rule".into(), rule.clone());
    }
    result
}

// Verify both profile hashes and the independent binding to the saved rule.
pub fn approval_matches(
    record: &SavedRule,
    approval: &slactlib::config::ExclusiveApproval,
    disabled_hash: &str,
    original_hash: &str,
    fingerprint: Option<&String>,
) -> Result<bool> {
    Ok(record.profile == approval.profile
        && approval.original_hash == original_hash
        && fingerprint.is_some_and(|h| h == disabled_hash)
        && match &approval.pending_hash {
            Some(hash) => *hash == pending_hash(record)?,
            None => record.disabled_hash == disabled_hash,
        })
}

pub fn pending_hash(record: &SavedRule) -> Result<String> {
    Ok(format!(
        "{:x}",
        Sha256::digest(serde_json::to_vec(&(VERSION, record))?)
    ))
}

fn check_file(file: &File) -> Result<()> {
    let m = file.metadata()?;
    if !m.is_file()
        || m.uid() != unsafe { libc::geteuid() }
        || m.nlink() != 1
        || m.mode() & 0o7777 != 0o600
        || m.len() > MAX_BYTES as u64
    {
        bail!("Unsafe rule storage file");
    }
    Ok(())
}

fn read_open(root: &File) -> Result<Option<(SavedRule, File)>> {
    let file = match open_at(root, PENDING.as_ref(), libc::O_RDONLY | libc::O_NONBLOCK, 0) {
        Ok(f) => f,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(e.into()),
    };
    check_file(&file)?;
    let mut bytes = Vec::new();
    (&file).take(MAX_BYTES as u64 + 1).read_to_end(&mut bytes)?;
    if bytes.len() > MAX_BYTES {
        bail!("Saved rule exceeds size limit");
    }
    // Require our canonical encoding too: this rejects duplicate JSON keys,
    // including duplicates inside the rule, and ambiguous representations.
    let env: Envelope =
        serde_json::from_slice(&bytes).map_err(|_| anyhow::anyhow!("Invalid saved rule format"))?;
    if env.version != VERSION
        || serde_json::to_vec(&env)? != bytes
        || pending_hash(&env.record)? != env.sha256
    {
        bail!("Saved rule version or integrity check failed");
    }
    validate(&env.record)?;
    Ok(Some((env.record, file)))
}

fn read_record(root: &File) -> Result<Option<SavedRule>> {
    let _guard = Guard::lock(root, false)?;
    Ok(read_open(root)?.map(|(r, _)| r))
}

fn unique() -> String {
    static NEXT: AtomicU64 = AtomicU64::new(0);
    format!(
        "{}-{}",
        std::process::id(),
        NEXT.fetch_add(1, Ordering::Relaxed)
    )
}

fn same_file(root: &File, name: &str, file: &File) -> bool {
    let Ok(other) = open_at(root, name.as_ref(), libc::O_RDONLY | libc::O_NONBLOCK, 0) else {
        return false;
    };
    let (Ok(a), Ok(b)) = (file.metadata(), other.metadata()) else {
        return false;
    };
    a.dev() == b.dev() && a.ino() == b.ino()
}

fn unlink(root: &File, name: &str) -> io::Result<()> {
    let c = CString::new(name).map_err(|_| io::ErrorKind::InvalidInput)?;
    if unsafe { libc::unlinkat(root.as_raw_fd(), c.as_ptr(), 0) } != 0 {
        Err(io::Error::last_os_error())
    } else {
        Ok(())
    }
}

fn save_at(root: &File, record: &SavedRule) -> Result<()> {
    validate(record)?;
    let bytes = serde_json::to_vec(&Envelope {
        version: VERSION,
        record: record.clone(),
        sha256: pending_hash(record)?,
    })?;
    if bytes.len() > MAX_BYTES {
        bail!("Saved rule exceeds size limit");
    }
    let _guard = Guard::lock(root, true)?;
    let tmp = format!(".pending-{}.tmp", unique());
    let mut file = open_at(
        root,
        tmp.as_ref(),
        libc::O_WRONLY | libc::O_CREAT | libc::O_EXCL,
        0o600,
    )?;
    let result = (|| -> Result<()> {
        check_file(&file)?;
        file.write_all(&bytes)?;
        file.sync_all()?;
        let from = CString::new(tmp.as_str())?;
        let to = CString::new(PENDING)?;
        let rc = unsafe {
            libc::renameat2(
                root.as_raw_fd(),
                from.as_ptr(),
                root.as_raw_fd(),
                to.as_ptr(),
                libc::RENAME_NOREPLACE,
            )
        };
        if rc != 0 {
            return Err(io::Error::last_os_error().into());
        }
        root.sync_all()?;
        Ok(())
    })();
    // Never unlink an existing name unless it still identifies our temp file.
    if result.is_err() && same_file(root, &tmp, &file) && unlink(root, &tmp).is_ok() {
        let _ = root.sync_all();
    }
    result
}

fn clear_at(root: &File, record: &SavedRule) -> Result<()> {
    let _guard = Guard::lock(root, true)?;
    let Some((saved, file)) = read_open(root)? else {
        bail!("No pending rule")
    };
    if saved != *record || !same_file(root, PENDING, &file) {
        bail!("Pending rule changed");
    }
    unlink(root, PENDING)?;
    root.sync_all()?;
    Ok(())
}

pub fn load() -> Result<Option<SavedRule>> {
    load_at(&state_home()?)
}

pub(crate) fn load_at(home: &Path) -> Result<Option<SavedRule>> {
    let Some(root) = open_root(home, false)? else {
        return Ok(None);
    };
    read_record(&root)
}

#[cfg(test)]
pub(crate) fn save_in(home: &Path, record: &SavedRule) -> Result<()> {
    let root = open_root(home, true)?.context("Cannot create rule storage")?;
    save_at(&root, record)
}

pub fn save(record: &SavedRule) -> Result<()> {
    let root = open_root(&state_home()?, true)?.context("Cannot create rule storage")?;
    save_at(&root, record)
}

pub fn clear(record: &SavedRule) -> Result<()> {
    let root = open_root(&state_home()?, false)?.context("No pending rule")?;
    clear_at(&root, record)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use std::{
        fs,
        os::unix::fs::{symlink, PermissionsExt},
    };

    struct State(std::path::PathBuf);
    impl State {
        fn new() -> Self {
            let p = std::env::temp_dir().join(format!("slact-rule-test-{}", unique()));
            fs::create_dir(&p).unwrap();
            fs::set_permissions(&p, fs::Permissions::from_mode(0o700)).unwrap();
            Self(p)
        }
        fn root(&self, create: bool) -> Result<Option<File>> {
            open_root(&self.0, create)
        }
    }
    impl Drop for State {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }
    fn record() -> SavedRule {
        SavedRule {
            profile: "Gaming".into(),
            disabled_hash: "a".repeat(64),
            rule: json!({"type":"and","filter":[{"type":"process","filter":{"name":"game","args":"private"}},{"type":"gamemode","filter":null}]}),
        }
    }
    #[test]
    fn roundtrip_no_clobber_and_matching_clear() {
        let s = State::new();
        assert!(s.root(false).unwrap().is_none());
        let root = s.root(true).unwrap().unwrap();
        assert!(read_record(&root).unwrap().is_none());
        save_at(&root, &record()).unwrap();
        assert_eq!(read_record(&root).unwrap(), Some(record()));
        assert!(save_at(&root, &record()).is_err());
        let mut other = record();
        other.profile = "Other".into();
        assert!(clear_at(&root, &other).is_err());
        clear_at(&root, &record()).unwrap();
        assert!(read_record(&root).unwrap().is_none());
    }
    #[test]
    fn rejects_invalid_schema_and_corruption() {
        let s = State::new();
        let root = s.root(true).unwrap().unwrap();
        for rule in [
            json!(null),
            json!({"type":"process","filter":{"name":"x","hook":"bad"}}),
            json!({"type":"and","filter":[{"type":"process","filter":{"name":1}}]}),
            json!({"type":"gamemode","extra":1}),
        ] {
            let mut r = record();
            r.rule = rule;
            assert!(save_at(&root, &r).is_err());
        }
        save_at(&root, &record()).unwrap();
        let p = s.0.join("slactlib/exclusive/pending.json");
        let bytes = fs::read(&p).unwrap();
        let mut v: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
        v["record"]["profile"] = json!("Other");
        fs::write(&p, serde_json::to_vec(&v).unwrap()).unwrap();
        assert!(read_record(&root).is_err());
        assert!(clear_at(&root, &record()).is_err());
        assert!(p.exists());
    }
    #[test]
    fn rejects_links_modes_and_oversize() {
        let s = State::new();
        let root = s.root(true).unwrap().unwrap();
        let p = s.0.join("slactlib/exclusive/pending.json");
        let foreign = s.0.join("foreign");
        fs::write(&foreign, b"keep").unwrap();
        symlink(&foreign, &p).unwrap();
        assert!(read_record(&root).is_err());
        assert!(save_at(&root, &record()).is_err());
        assert_eq!(fs::read(&foreign).unwrap(), b"keep");
        fs::remove_file(&p).unwrap();
        save_at(&root, &record()).unwrap();
        fs::set_permissions(&p, fs::Permissions::from_mode(0o644)).unwrap();
        assert!(read_record(&root).is_err());
        fs::set_permissions(&p, fs::Permissions::from_mode(0o600)).unwrap();
        fs::write(&p, vec![b' '; MAX_BYTES + 1]).unwrap();
        assert!(read_record(&root).is_err());
    }

    #[test]
    fn rejects_unsafe_directories_and_hardlinks() {
        let s = State::new();
        let root = s.root(true).unwrap().unwrap();
        save_at(&root, &record()).unwrap();
        let dir = s.0.join("slactlib/exclusive");
        let pending = dir.join(PENDING);
        let link = s.0.join("hardlink");
        fs::hard_link(&pending, &link).unwrap();
        assert!(read_record(&root).is_err());
        assert!(clear_at(&root, &record()).is_err());
        assert!(link.exists() && pending.exists());
        fs::remove_file(link).unwrap();
        fs::set_permissions(&dir, fs::Permissions::from_mode(0o755)).unwrap();
        assert!(s.root(false).is_err());
        fs::set_permissions(&dir, fs::Permissions::from_mode(0o700)).unwrap();
        fs::rename(&dir, s.0.join("real")).unwrap();
        symlink(s.0.join("real"), &dir).unwrap();
        assert!(s.root(false).is_err());
        let alias = s.0.join("alias");
        symlink(&s.0, &alias).unwrap();
        assert!(open_root(&alias.join("nested"), true).is_err());
        assert!(!s.0.join("nested").exists());
    }

    #[test]
    fn rejects_unknown_versions_and_checksums_even_in_canonical_encoding() {
        let s = State::new();
        let root = s.root(true).unwrap().unwrap();
        save_at(&root, &record()).unwrap();
        let pending = s.0.join("slactlib/exclusive").join(PENDING);
        for (version, sha256) in [
            (VERSION + 1, pending_hash(&record()).unwrap()),
            (VERSION, "0".repeat(64)),
        ] {
            let env = Envelope {
                version,
                record: record(),
                sha256,
            };
            fs::write(&pending, serde_json::to_vec(&env).unwrap()).unwrap();
            assert!(read_record(&root).is_err());
            assert!(clear_at(&root, &record()).is_err());
            assert!(pending.exists());
        }
    }
}
