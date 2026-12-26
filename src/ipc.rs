use anyhow::{bail, Context, Result};
use serde::Deserialize;
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::{
    collections::BTreeMap,
    io::{BufRead, BufReader, Read, Write},
    os::unix::net::UnixStream,
    path::{Path, PathBuf},
    time::Duration,
};

#[derive(Debug, Default, Deserialize)]
pub struct Profiles {
    pub profiles: BTreeMap<String, Value>,
    pub current_profile: Option<String>,
    pub auto_switch: bool,
    #[serde(default)]
    pub profile_hooks: BTreeMap<String, Value>,
}

trait Transport: Read + Write + Send {}
impl<T: Read + Write + Send> Transport for T {}

pub struct Client {
    stream: BufReader<Box<dyn Transport>>,
}

pub fn socket_path() -> PathBuf {
    let system = PathBuf::from("/run/lactd.sock");
    if system.exists() {
        system
    } else {
        PathBuf::from(format!("/run/user/{}/lactd.sock", unsafe {
            libc::geteuid()
        }))
    }
}

impl Client {
    pub fn connect(path: &Path) -> Result<Self> {
        let stream = UnixStream::connect(path).context("Не удалось подключиться к LACT")?;
        stream.set_read_timeout(Some(Duration::from_secs(8)))?;
        stream.set_write_timeout(Some(Duration::from_secs(8)))?;
        Ok(Self::from_io(stream))
    }

    /// Wrap an already configured transport, including a fake IPC endpoint.
    pub fn from_io(stream: impl Read + Write + Send + 'static) -> Self {
        Self {
            stream: BufReader::new(Box::new(stream)),
        }
    }

    // Only the typed methods below can issue requests.
    fn request(&mut self, command: &'static str, args: Value) -> Result<Value> {
        let mut bytes = serde_json::to_vec(&json!({"command": command, "args": args}))?;
        bytes.push(b'\n');
        self.stream
            .get_mut()
            .write_all(&bytes)
            .context("Ошибка записи IPC; состояние могло измениться")?;
        let mut line = Vec::new();
        (&mut self.stream)
            .take(16 * 1024 * 1024 + 1)
            .read_until(b'\n', &mut line)
            .context("Ошибка чтения IPC; состояние могло измениться")?;
        if line.len() > 16 * 1024 * 1024 || !line.ends_with(b"\n") {
            bail!("Неполный ответ IPC; состояние могло измениться");
        }
        let reply: Value = serde_json::from_slice(&line).context("Некорректный ответ LACT")?;
        if reply["status"] != "ok" {
            bail!("LACT отклонил запрос {command}; проверьте состояние LACT");
        }
        Ok(reply.get("data").cloned().unwrap_or(Value::Null))
    }

    pub fn version(&mut self) -> Result<String> {
        let info = self.request("system_info", Value::Null)?;
        Ok(info["version"].as_str().unwrap_or("unknown").to_owned())
    }

    pub fn profiles(&mut self) -> Result<Profiles> {
        Ok(serde_json::from_value(self.request(
            "list_profiles",
            json!({"include_state": false}),
        )?)?)
    }

    pub fn profile(&mut self, name: Option<&str>) -> Result<Value> {
        let value = self.request("get_profile", json!({"name": name}))?;
        if !value.is_object() {
            bail!("Профиль отсутствует или имеет неизвестный формат");
        }
        Ok(value)
    }

    pub fn fingerprint(&mut self, name: &str) -> Result<String> {
        let value = self.profile(Some(name))?;
        if value.is_null() || !value.is_object() {
            bail!("Профиль {name} отсутствует");
        }
        fingerprint_value(&value)
    }

    pub fn create(&mut self, name: &str, default_base: bool) -> Result<()> {
        self.request(
            "create_profile",
            json!({"name": name, "base": if default_base {"default"} else {"empty"}}),
        )?;
        Ok(())
    }

    // Set only the native rule. The caller must first verify that hooks are
    // absent: LACT replaces hooks as well as the rule in this request.
    pub fn set_profile_rule(&mut self, name: &str, rule: Option<&Value>) -> Result<()> {
        let reply = self.request(
            "set_profile_rule",
            json!({"name": name, "rule": rule, "hooks": {}}),
        )?;
        if !reply.is_null() {
            bail!("Неизвестный результат изменения правила; проверьте LACT");
        }
        Ok(())
    }
}

pub fn fingerprint_value(value: &Value) -> Result<String> {
    Ok(format!("{:x}", Sha256::digest(serde_json::to_vec(value)?)))
}

#[derive(Debug)]
pub struct PreHoldMismatch(String);

impl std::fmt::Display for PreHoldMismatch {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "Профиль {} изменился или не подтверждён", self.0)
    }
}

impl std::error::Error for PreHoldMismatch {}

pub struct Session<'a> {
    client: &'a mut Client,
    cookie: Option<u64>,
    name: String,
    previous: Option<String>,
    fingerprint: String,
    follow: bool,
}

impl<'a> Session<'a> {
    pub fn acquire(client: &'a mut Client, name: &str, fingerprint: &str) -> Result<Self> {
        Self::acquire_inner(client, name, fingerprint, false)
    }
    pub fn acquire_follow(client: &'a mut Client, name: &str, fingerprint: &str) -> Result<Self> {
        Self::acquire_inner(client, name, fingerprint, true)
    }
    fn acquire_inner(
        client: &'a mut Client,
        name: &str,
        fingerprint: &str,
        follow: bool,
    ) -> Result<Self> {
        let state = client.profiles()?;
        if !state.auto_switch {
            bail!("Авто режим выключен: возможен чужой hold или ручной режим");
        }
        if !state.profiles.contains_key(name) {
            bail!("Профиль {name} изменился или не подтверждён");
        }
        if client.fingerprint(name)? != fingerprint {
            return Err(PreHoldMismatch(name.into()).into());
        }
        // LACT has no atomic check or hold enumeration. A competing client can race us.
        let cookie = client
            .request("hold_profile", json!({"name": name}))
            .context("Не удалось удержать профиль; LACT мог изменить состояние. Проверьте вручную")?
            .as_u64()
            .context("Нет cookie; LACT мог изменить состояние. Проверьте вручную")?;
        let mut session = Self {
            client,
            cookie: Some(cookie),
            name: name.into(),
            previous: state.current_profile,
            fingerprint: fingerprint.into(),
            follow,
        };
        if let Err(e) = session.check() {
            let cleanup = session.release();
            bail!("{e}; результат освобождения: {cleanup:?}");
        }
        Ok(session)
    }

    pub fn check(&mut self) -> Result<()> {
        let state = self.client.profiles()?;
        if state.auto_switch || state.current_profile.as_deref() != Some(&self.name) {
            bail!("Конфликт удержания профиля {}", self.name);
        }
        if self.client.fingerprint(&self.name)? != self.fingerprint {
            bail!("Удерживаемый профиль {} изменился", self.name);
        }
        Ok(())
    }

    pub fn release(&mut self) -> Result<()> {
        let Some(cookie) = self.cookie.take() else {
            return Ok(());
        };
        self.client
            .request("release_profile", json!({"cookie": cookie}))
            .context("Ошибка освобождения; проверьте LACT вручную")?;
        let state = self
            .client
            .profiles()
            .context("Не удалось проверить восстановление LACT")?;
        if !state.auto_switch {
            bail!("Авто режим не восстановлен: возможен чужой hold; проверьте LACT вручную");
        }
        if !self.follow && state.current_profile != self.previous {
            bail!("Текущий профиль отличается от снимка: возможно, авто режим уже переключился или возник конфликт. Проверьте LACT");
        }
        Ok(())
    }
}

impl Drop for Session<'_> {
    fn drop(&mut self) {
        if self.cookie.is_some() {
            if let Err(e) = self.release() {
                eprintln!("Внимание: {e:#}");
            }
        }
    }
}

// Rule operations also require the complete profile and hook responses.
pub fn valid_rule_version(version: &str) -> bool {
    let mut parts = version.split('.');
    let valid = |s: &str| {
        !s.is_empty()
            && (s.len() == 1 || !s.starts_with('0'))
            && s.bytes().all(|b| b.is_ascii_digit())
            && s.parse::<u32>().is_ok()
    };
    (0..3).all(|_| parts.next().is_some_and(valid)) && parts.next().is_none()
}

// Empty is an enum variant in these verified LACT schema versions. Unknown
// versions use the explicitly confirmed Default base.
pub fn supports_empty(version: &str) -> bool {
    matches!(version, "0.10.1" | "0.10.2")
}
