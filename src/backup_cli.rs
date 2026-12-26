use anyhow::{bail, Context, Result};
use slactlib::{
    backup::{self, Kind, Phase, Store},
    config::{self, Lock},
    ipc::{self, Client},
};
use std::io::{self, IsTerminal};

const HELP: &str = "slactlib backup before\n\
slactlib backup after ID\n\
slactlib backup list\n\
slactlib backup show ID before|after\n\
slactlib backup compare ID\n\
slactlib backup restore ID before|after\n\
Before/after require the watcher to be stopped. Restore opens a draft for live review.\n\
Compare covers saved GPU fields and slactlib rules, not all LACT settings.\n\
Legacy names may be Not captured. GPU data is never restored.";

fn phase(s: &str) -> Result<Phase> {
    match s {
        "before" => Ok(Phase::Before),
        "after" => Ok(Phase::After),
        _ => bail!("Expected before or after"),
    }
}
fn observe() -> Result<backup::Snapshot> {
    let dir = config::directory()?;
    let mut client = Client::connect(&ipc::socket_path())?;
    backup::capture(&mut client, &dir)
}
pub fn run(args: &[String]) -> Result<()> {
    let args: Vec<&str> = args.iter().map(String::as_str).collect();
    match args.as_slice() {
        [] | ["--help"] => {
            println!("{HELP}");
            Ok(())
        }
        ["before"] => {
            let _lock = Lock::acquire(&config::directory()?)
                .context("Stop the watcher before taking a snapshot")?;
            let snapshot = observe()?;
            let id = Store::open()?.begin(Kind::Manual, snapshot)?;
            println!("{id}");
            Ok(())
        }
        ["after", id] => {
            let _lock = Lock::acquire(&config::directory()?)
                .context("Stop the watcher before taking a snapshot")?;
            let store = Store::open()?;
            if store.read(id, Phase::Before)?.kind != Kind::Manual {
                bail!("Not a manual snapshot");
            }
            let observed = observe();
            let complete = observed.is_ok();
            store
                .finish(id, observed.ok(), complete)
                .context("Could not save the after snapshot")?;
            if !complete {
                bail!("Snapshot {id} is incomplete; inspect LACT and local settings");
            }
            println!("{id}: complete");
            Ok(())
        }
        ["list"] => {
            let store = match Store::existing() {
                Ok(store) => store,
                Err(e)
                    if e.downcast_ref::<std::io::Error>()
                        .and_then(|e| e.raw_os_error())
                        == Some(libc::ENOENT) =>
                {
                    return Ok(())
                }
                Err(e) => return Err(e),
            };
            for id in store.list()? {
                let status = match store.read(&id, Phase::Before) {
                    Err(_) => "invalid before",
                    Ok(_) => match store.read(&id, Phase::After) {
                        Ok(r) if r.complete => "complete",
                        Ok(_) => "incomplete",
                        Err(_) => "incomplete (no valid after)",
                    },
                };
                println!("{id}  {status}");
            }
            Ok(())
        }
        ["show", id, which] => {
            let json = Store::existing()?.record_json(id, phase(which)?)?;
            println!("{json}");
            Ok(())
        }
        ["compare", id] => {
            let store = Store::existing()?;
            let before = store
                .read(id, Phase::Before)?
                .snapshot
                .context("Missing before state")?;
            let after = store.read(id, Phase::After)?;
            if !after.complete {
                println!("INCOMPLETE: observed data may be partial");
            }
            let complete = after.complete;
            let after = after
                .snapshot
                .context("Missing after state; comparison is Unknown")?;
            for line in backup::compare(&before, &after, complete) {
                println!("{line}");
            }
            Ok(())
        }
        ["restore", id, which] => {
            if !io::stdin().is_terminal() || !io::stdout().is_terminal() {
                bail!("Restore requires a terminal");
            }
            let which = phase(which)?;
            let record = Store::existing()?.read(id, which)?;
            if which == Phase::After && !record.complete {
                bail!("Cannot restore an incomplete result");
            }
            let rules = record.snapshot.context("Snapshot has no rules")?.rules;
            crate::tui::run_with_rules(false, Some(rules))
        }
        _ => bail!("{HELP}"),
    }
}
