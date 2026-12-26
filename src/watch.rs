//! Shared watcher loop. Dry run uses the same monitor and planner without IPC.
use crate::{
    config::Settings,
    connector::Connector,
    ipc::{Client, PreHoldMismatch, Session},
    observe::{Identity, Inventory},
    policy::{Mode, Planner},
};
use anyhow::{bail, Context, Result};
use serde_json::json;
use std::{
    collections::BTreeMap,
    io::{self, Write},
    os::fd::{AsRawFd, FromRawFd, OwnedFd},
    sync::{
        atomic::{AtomicBool, Ordering},
        Arc,
    },
    time::{Duration, Instant},
};

const RECONCILE: Duration = Duration::from_secs(120);
const FALLBACK: Duration = Duration::from_secs(5);

pub struct Monitor {
    inventory: Inventory,
    connector: Option<Connector>,
    pidfds: BTreeMap<u32, (Identity, OwnedFd)>,
    pidfd_ok: bool,
    automatic: bool,
    settings: Settings,
    planner: Planner,
    clock: Instant,
    next_scan: Instant,
    blocked: bool,
    mode: Mode,
}
impl Monitor {
    pub fn new(settings: Settings, force_fallback: bool, automatic: bool) -> io::Result<Self> {
        Self::with_game_delay(
            settings,
            force_fallback,
            automatic,
            crate::delay::DEFAULT_SECONDS,
        )
    }
    fn with_game_delay(
        settings: Settings,
        force_fallback: bool,
        automatic: bool,
        game_delay: u8,
    ) -> io::Result<Self> {
        // Subscribe first: events occurring during inventory remain queued.
        let connector = if force_fallback {
            None
        } else {
            match Connector::open() {
                Ok(c) => Some(c),
                Err(e) => {
                    eprintln!("proc connector недоступен: {e}; опрос каждые 5 с");
                    None
                }
            }
        };
        let mut inventory = Inventory::default();
        inventory.reconcile()?;
        let clock = Instant::now();
        let mut planner = Planner::with_game_delay(game_delay);
        let mode = planner.update_ms(0, inventory.mode(&settings, automatic));
        let mut this = Self {
            inventory,
            connector,
            pidfds: BTreeMap::new(),
            pidfd_ok: true,
            automatic,
            settings,
            planner,
            clock,
            next_scan: clock + RECONCILE,
            blocked: false,
            mode,
        };
        this.sync_pidfds();
        this.next_scan = clock + this.interval();
        Ok(this)
    }
    fn interval(&self) -> Duration {
        if self.connector.is_some() && self.pidfd_ok {
            RECONCILE
        } else {
            FALLBACK
        }
    }
    pub fn backend(&self) -> &'static str {
        match (self.connector.is_some(), self.pidfd_ok) {
            (true, true) => "connector+pidfd",
            (true, false) => "connector+scan",
            (false, true) => "scan+pidfd",
            (false, false) => "scan",
        }
    }
    pub fn mode(&self) -> Mode {
        self.mode
    }
    fn sync_pidfds(&mut self) {
        if !self.pidfd_ok {
            return;
        }
        let tracked = self.inventory.tracked(&self.settings, self.automatic);
        self.pidfds
            .retain(|pid, (id, _)| tracked.contains(id) && *pid == id.pid);
        for id in tracked {
            if self.pidfds.contains_key(&id.pid) {
                continue;
            }
            let raw = unsafe { libc::syscall(libc::SYS_pidfd_open, id.pid, 0) as i32 };
            if raw < 0 {
                let error = io::Error::last_os_error();
                if error.raw_os_error() != Some(libc::ESRCH) {
                    eprintln!("pidfd недоступен: {error}; включён опрос");
                    self.pidfd_ok = false;
                    self.pidfds.clear();
                    self.next_scan = Instant::now() + FALLBACK;
                    break;
                }
                self.inventory.remove(id.pid);
                self.next_scan = Instant::now();
                continue;
            }
            let fd = unsafe { OwnedFd::from_raw_fd(raw) };
            // PID might have been recycled between reading /proc and opening it.
            if self.inventory.current(id) {
                self.pidfds.insert(id.pid, (id, fd));
            } else {
                self.inventory.remove(id.pid);
                self.next_scan = Instant::now();
            }
        }
    }
    pub fn step(&mut self, max_wait: Duration) -> io::Result<Mode> {
        let now = Instant::now();
        let mut deadline = (now + max_wait).min(self.next_scan);
        if !self.blocked {
            if let Some(t) = self.inventory.next_retry() {
                deadline = deadline.min(t);
            }
            if let Some(ms) = self.planner.deadline_ms() {
                deadline = deadline.min(self.clock + Duration::from_millis(ms));
            }
        }
        let wait = deadline.saturating_duration_since(now);
        let ms = if wait.is_zero() {
            0
        } else {
            wait.as_millis().saturating_add(1).min(i32::MAX as u128) as i32
        };
        let mut fds = Vec::with_capacity(self.pidfds.len() + 1);
        if let Some(c) = &self.connector {
            fds.push(libc::pollfd {
                fd: c.as_raw_fd(),
                events: libc::POLLIN,
                revents: 0,
            });
        }
        let offset = fds.len();
        let pids: Vec<_> = self.pidfds.keys().copied().collect();
        for pid in &pids {
            fds.push(libc::pollfd {
                fd: self.pidfds[pid].1.as_raw_fd(),
                events: libc::POLLIN,
                revents: 0,
            });
        }
        let rc = unsafe { libc::poll(fds.as_mut_ptr(), fds.len() as _, ms) };
        if rc < 0 {
            let e = io::Error::last_os_error();
            if e.kind() == io::ErrorKind::Interrupted {
                return Ok(self.mode);
            }
            return Err(e);
        }
        let now = Instant::now();
        let mut reconcile = now >= self.next_scan;
        let mut dirty = false;
        for (i, pid) in pids.iter().enumerate() {
            if fds[offset + i].revents != 0 {
                self.pidfds.remove(pid);
                self.inventory.remove(*pid);
                dirty = true;
                // Refresh only this PID in case it has already been reused.
                let _ = self.inventory.exec(*pid);
            }
        }
        if offset != 0 && fds[0].revents != 0 {
            if fds[0].revents & (libc::POLLHUP | libc::POLLNVAL) != 0 {
                self.connector = None;
                reconcile = true;
            } else if let Some(c) = &self.connector {
                let (events, lost) = c.drain();
                reconcile |= lost;
                for pid in events {
                    let was_relevant = self.inventory.relevant(pid, &self.settings, self.automatic);
                    dirty |= was_relevant;
                    if let Err(e) = self.inventory.exec(pid) {
                        if !matches!(
                            e.kind(),
                            io::ErrorKind::NotFound | io::ErrorKind::PermissionDenied
                        ) && e.raw_os_error() != Some(libc::ESRCH)
                        {
                            reconcile = true;
                        }
                    } else {
                        dirty |= was_relevant
                            || self.inventory.relevant(pid, &self.settings, self.automatic);
                    }
                }
            }
        }
        if reconcile {
            match self.inventory.reconcile() {
                Ok(()) => {
                    self.blocked = false;
                    self.next_scan = now + self.interval();
                    dirty = true;
                }
                Err(e) => {
                    self.planner.scan_failed();
                    self.blocked = true;
                    self.next_scan = now + FALLBACK;
                    eprintln!("Сверка /proc не удалась, режим сохранён: {e}");
                    return Ok(self.mode);
                }
            }
        }
        if self.blocked {
            return Ok(self.mode);
        }
        dirty |= self.inventory.retry(now);
        if dirty {
            self.sync_pidfds();
        }
        let ms = self.clock.elapsed().as_millis().min(u64::MAX as u128) as u64;
        if !dirty
            && self
                .planner
                .deadline_ms()
                .is_none_or(|deadline| ms < deadline)
        {
            return Ok(self.mode);
        }
        let desired = self.inventory.mode(&self.settings, self.automatic);
        if desired < self.mode
            && self
                .inventory
                .uncertain_mode(&self.settings, self.automatic)
                > desired
        {
            self.planner.scan_failed();
            return Ok(self.mode);
        }
        self.mode = self.planner.update_ms(ms, desired);
        Ok(self.mode)
    }
}

#[derive(Default)]
pub struct Options {
    pub dry_run: bool,
    /// Load saved settings and delay for a dry run.
    pub configured: bool,
    pub fallback: bool,
    pub manual_only: bool,
    pub seconds: Option<u64>,
}
fn name(mode: Mode) -> &'static str {
    match mode {
        Mode::Desktop => "DESKTOP",
        Mode::Work => "WORK",
        Mode::Game => "GAME",
    }
}
fn emit(event: serde_json::Value) -> Result<()> {
    let mut out = io::stdout().lock();
    writeln!(out, "{event}")?;
    out.flush()?;
    Ok(())
}
pub fn run(settings: Settings, options: Options) -> Result<()> {
    settings.validate_mappings()?;
    if !options.dry_run {
        for name in crate::setup::active_names(&settings)? {
            if !settings.fingerprints.contains_key(&name) {
                bail!("Сначала запустите мастер: нет согласия на профиль {name}");
            }
        }
    }
    let stop = Arc::new(AtomicBool::new(false));
    signal_hook::flag::register(signal_hook::consts::SIGINT, Arc::clone(&stop))?;
    signal_hook::flag::register(signal_hook::consts::SIGTERM, Arc::clone(&stop))?;
    let startup = Instant::now();
    let game_delay = if options.dry_run && !options.configured {
        crate::delay::DEFAULT_SECONDS
    } else {
        crate::delay::load().context("Не удалось прочитать задержку GAME")?
    };
    let mut monitor = Monitor::with_game_delay(
        settings.clone(),
        options.fallback,
        !options.manual_only,
        game_delay,
    )
    .context("Не удалось построить инвентарь")?;
    let ready = Instant::now();
    let mut mode = monitor.mode();
    if options.dry_run {
        emit(
            json!({"event":"ready", "backend":monitor.backend(), "startup_ms":startup.elapsed().as_secs_f64()*1000.0, "mode":name(mode), "profile":settings.target(mode), "reason":monitor.inventory.reason(mode, &settings, !options.manual_only)}),
        )?;
    } else if options.seconds.is_some() {
        bail!("Ограничение времени доступно только в dry-run");
    }
    let duration = options.seconds.map(Duration::from_secs);
    let done = |stop: &AtomicBool| {
        stop.load(Ordering::Relaxed) || duration.is_some_and(|d| ready.elapsed() >= d)
    };
    let wait = || {
        duration.map_or(Duration::from_secs(30), |d| {
            d.saturating_sub(ready.elapsed())
                .min(Duration::from_secs(30))
        })
    };
    if options.dry_run {
        while !done(&stop) {
            let next = monitor.step(wait())?;
            if next != mode {
                mode = next;
                emit(
                    json!({"event":"transition", "elapsed_ms":ready.elapsed().as_millis(), "mode":name(mode), "profile":settings.target(mode), "reason":monitor.inventory.reason(mode, &settings, !options.manual_only)}),
                )?;
            }
        }
        return Ok(());
    }
    let mut client = Client::connect(&crate::ipc::socket_path())?;
    drive(
        &mut client,
        &settings,
        mode,
        || done(&stop),
        |duration| monitor.step(duration),
    )
}

fn drive(
    client: &mut Client,
    settings: &Settings,
    mut mode: Mode,
    done: impl Fn() -> bool,
    mut step: impl FnMut(Duration) -> io::Result<Mode>,
) -> Result<()> {
    let follow = settings.target(Mode::Desktop).is_none();
    while !done() {
        let mut wait_for_change = || -> Result<Mode> {
            while !done() {
                let next = step(Duration::from_secs(30))?;
                if next != mode {
                    return Ok(next);
                }
            }
            Ok(mode)
        };
        let Some(label) = settings.target(mode) else {
            mode = wait_for_change()?;
            continue;
        };
        let fingerprint = settings
            .fingerprints
            .get(label)
            .context("Сначала запустите мастер: нет согласия на профиль")?;
        let acquired = if follow {
            Session::acquire_follow(client, label, fingerprint)
        } else {
            Session::acquire(client, label, fingerprint)
        };
        let mut session = match acquired {
            Ok(session) => session,
            Err(e) if e.is::<PreHoldMismatch>() => {
                eprintln!(
                    "Профиль {} изменился; hold пропущен до смены режима",
                    crate::doctor::safe_name(label)
                );
                mode = wait_for_change()?;
                continue;
            }
            Err(e) => return Err(e),
        };
        eprintln!("Активен {}", crate::doctor::safe_name(label));
        let mut check = Instant::now() + FALLBACK;
        loop {
            if done() {
                session.release()?;
                return Ok(());
            }
            let next = step(check.saturating_duration_since(Instant::now()))?;
            if Instant::now() >= check {
                session.check()?;
                check = Instant::now() + FALLBACK;
            }
            if next != mode {
                session.release()?;
                mode = next;
                break;
            }
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{fs, os::unix::fs::symlink};

    #[test]
    fn drive_skips_mismatched_game_until_next_transition() {
        use crate::config::{DesktopTarget, ProfileMappings};
        use std::{
            cell::Cell,
            io::{BufRead, BufReader},
            os::unix::net::UnixStream,
            thread,
        };

        let profile = json!({"gpus":{},"rule":null,"hooks":{}});
        let hash = crate::ipc::fingerprint_value(&profile).unwrap();
        let settings = Settings {
            mappings: Some(ProfileMappings {
                desktop: DesktopTarget::Follow,
                game: "Gaming".into(),
                work: None,
            }),
            fingerprints: [("Gaming".into(), hash)].into(),
            ..Settings::default()
        };
        let (client_stream, server_stream) = UnixStream::pair().unwrap();
        let server = thread::spawn(move || {
            let mut reader = BufReader::new(server_stream.try_clone().unwrap());
            let mut stream = server_stream;
            let mut commands = Vec::new();
            let mut reads = 0;
            let mut held = false;
            loop {
                let mut line = String::new();
                if reader.read_line(&mut line).unwrap() == 0 {
                    break;
                }
                let req: serde_json::Value = serde_json::from_str(&line).unwrap();
                let command = req["command"].as_str().unwrap();
                commands.push(command.to_owned());
                let data = match command {
                    "list_profiles" => json!({"profiles":{"Gaming":null},
                        "auto_switch":!held,"current_profile":if held { "Gaming" } else { "Desktop" }}),
                    "get_profile" => {
                        reads += 1;
                        if reads == 1 {
                            json!({"gpus":{"changed":true}})
                        } else {
                            profile.clone()
                        }
                    }
                    "hold_profile" => {
                        assert!(!held);
                        assert_eq!(req["args"]["name"], "Gaming");
                        held = true;
                        json!(1)
                    }
                    "release_profile" => {
                        assert!(held);
                        assert_eq!(req["args"]["cookie"], 1);
                        held = false;
                        serde_json::Value::Null
                    }
                    c => panic!("unexpected IPC command {c}"),
                };
                writeln!(stream, "{}", json!({"status":"ok","data":data})).unwrap();
            }
            commands
        });
        let mut client = Client::from_io(client_stream);
        let steps = Cell::new(0);
        let result = drive(
            &mut client,
            &settings,
            Mode::Game,
            || steps.get() == 5,
            |_| {
                let i = steps.get();
                steps.set(i + 1);
                Ok([
                    Mode::Game,
                    Mode::Game,
                    Mode::Desktop,
                    Mode::Game,
                    Mode::Desktop,
                ][i])
            },
        );
        drop(client);
        let commands = server.join().unwrap();
        result.unwrap();
        assert_eq!(steps.get(), 5);
        assert_eq!(
            commands,
            [
                "list_profiles",
                "get_profile",
                "list_profiles",
                "get_profile",
                "hold_profile",
                "list_profiles",
                "get_profile",
                "release_profile",
                "list_profiles"
            ]
        );
    }

    #[test]
    fn configured_follow_drives_only_owned_holds_and_returns_to_native() {
        use crate::config::{self, DesktopTarget, ProfileMappings};
        use std::{
            cell::Cell,
            io::{BufRead, BufReader, Write},
            os::unix::net::UnixListener,
            thread,
        };
        let root = std::env::temp_dir().join(format!("slactlib-watch-{}", crate::backup::nonce()));
        fs::create_dir(&root).unwrap();
        let sock = root.join("fake.sock");
        let listener = UnixListener::bind(&sock).unwrap();
        let server = thread::spawn(move || {
            let (mut stream, _) = listener.accept().unwrap();
            let mut reader = BufReader::new(stream.try_clone().unwrap());
            let mut current = "AI".to_owned();
            let mut auto = true;
            let mut holds = Vec::new();
            let mut releases = Vec::new();
            loop {
                let mut line = String::new();
                if reader.read_line(&mut line).unwrap() == 0 {
                    break;
                }
                let req: serde_json::Value = serde_json::from_str(&line).unwrap();
                let data = match req["command"].as_str().unwrap() {
                    "list_profiles" => {
                        json!({"profiles":{"Desktop":null,"Gaming":null,"AI":null,"Rendering":null},
                        "auto_switch":auto,"current_profile":current})
                    }
                    "get_profile" => json!({"gpus":{},"rule":null,"hooks":{}}),
                    "hold_profile" => {
                        assert!(auto, "must never take over a foreign hold");
                        current = req["args"]["name"].as_str().unwrap().into();
                        holds.push(current.clone());
                        auto = false;
                        json!(holds.len())
                    }
                    "release_profile" => {
                        releases.push(req["args"]["cookie"].as_u64().unwrap());
                        auto = true;
                        current = "Rendering".into();
                        serde_json::Value::Null
                    }
                    c => panic!("unexpected IPC command {c}"),
                };
                writeln!(stream, "{}", json!({"status":"ok","data":data})).unwrap();
            }
            (holds, releases)
        });
        let hash =
            crate::ipc::fingerprint_value(&json!({"gpus":{},"rule":null,"hooks":{}})).unwrap();
        let settings = Settings {
            mappings: Some(ProfileMappings {
                desktop: DesktopTarget::Follow,
                game: "Gaming".into(),
                work: Some("AI".into()),
            }),
            work_enabled: true,
            fingerprints: [("Gaming".into(), hash.clone()), ("AI".into(), hash)].into(),
            ..Settings::default()
        };
        config::save(&root, &settings).unwrap();
        let settings = config::load(&root).unwrap();
        let mut client = Client::connect(&sock).unwrap();
        let n = Cell::new(0);
        drive(
            &mut client,
            &settings,
            Mode::Desktop,
            || n.get() == 3,
            |_| {
                let i = n.get();
                n.set(i + 1);
                Ok([Mode::Game, Mode::Work, Mode::Desktop][i])
            },
        )
        .unwrap();
        drop(client);
        let (holds, releases) = server.join().unwrap();
        assert_eq!(holds, ["Gaming", "AI"]);
        assert_eq!(releases, [1, 2]);
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn blocked_monitor_ignores_overdue_retry_and_planner_deadlines() {
        let root = std::env::temp_dir().join(format!("lact-t002-blocked-{}", std::process::id()));
        fs::create_dir(&root).unwrap();
        let p = root.join("42");
        fs::create_dir(&p).unwrap();
        let wine = root.join("wine64");
        fs::write(&wine, b"binary").unwrap();
        symlink(wine, p.join("exe")).unwrap();
        fs::write(
            p.join("stat"),
            format!("42 (wine64) S {} 10", vec!["0"; 18].join(" ")),
        )
        .unwrap();
        fs::write(p.join("cmdline"), b"wine64\0C:\\Games\\Test\\game.exe\0").unwrap();
        fs::write(p.join("cgroup"), b"0::/user.slice/test.scope").unwrap();
        fs::write(p.join("environ"), b"WINEPREFIX=/tmp/example\0").unwrap();
        fs::write(p.join("maps"), b"").unwrap();

        let mut monitor = Monitor::new(Settings::default(), true, false).unwrap();
        monitor.pidfds.clear();
        monitor.inventory = Inventory::new(root.clone(), unsafe { libc::geteuid() });
        monitor.inventory.reconcile().unwrap();
        assert!(monitor.inventory.next_retry().is_some());
        monitor.blocked = true;
        monitor.next_scan = Instant::now() + Duration::from_secs(5);
        std::thread::sleep(Duration::from_millis(350));
        let start = Instant::now();
        monitor.step(Duration::from_millis(60)).unwrap();
        let retry_wait = start.elapsed();

        monitor.inventory = Inventory::new(root.clone(), unsafe { libc::geteuid() });
        monitor.clock = Instant::now() - Duration::from_secs(10);
        monitor.planner.update_ms(0, Mode::Game);
        monitor.planner.update_ms(1, Mode::Desktop);
        let start = Instant::now();
        monitor.step(Duration::from_millis(60)).unwrap();
        let planner_wait = start.elapsed();
        fs::remove_dir_all(root).unwrap();
        assert!(
            retry_wait >= Duration::from_millis(40),
            "retry wait: {retry_wait:?}"
        );
        assert!(
            planner_wait >= Duration::from_millis(40),
            "planner wait: {planner_wait:?}"
        );
    }
}
