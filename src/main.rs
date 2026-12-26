use anyhow::{bail, Result};
use slactlib::{
    config::{self, Lock},
    ipc::{self, Client},
    watch,
};
use std::io::{self, IsTerminal};

mod backup_cli;
mod gaming;
mod rule_store;
mod tui;

fn watch() -> Result<()> {
    let dir = config::directory()?;
    let _lock = Lock::acquire(&dir)?;
    let settings = config::load(&dir)?;
    watch::run(settings, watch::Options::default())
}
fn inspect() -> Result<()> {
    let mut client = Client::connect(&ipc::socket_path())?;
    let state = client.profiles()?;
    let version = client.version().unwrap_or_else(|_| "unknown".into());
    println!("LACT version: {version}");
    println!(
        "LACT: auto mode={}, profiles={:?}",
        state.auto_switch,
        state
            .profiles
            .keys()
            .map(|n| slactlib::doctor::safe_name(n))
            .collect::<Vec<_>>()
    );
    Ok(())
}
fn doctor() -> Result<()> {
    let settings = config::load(&config::directory()?)?;
    let mut client = Client::connect(&ipc::socket_path())?;
    for line in slactlib::doctor::inspect(&mut client, &settings)? {
        println!("{line}");
    }
    Ok(())
}
fn main() -> Result<()> {
    let args: Vec<_> = std::env::args().skip(1).collect();
    if args.first().is_some_and(|s| s == "backup") {
        return backup_cli::run(&args[1..]);
    }
    if args.first().is_some_and(|s| s == "gaming") {
        return gaming::run(&args[1..]);
    }
    if args.first().is_some_and(|s| s == "delay") {
        return slactlib::delay::run(&args[1..]);
    }
    if args.len() > 1 {
        bail!("Usage: slactlib [setup|watch|inspect|--demo|--help]");
    }
    match args.first().map(String::as_str) {
        Some("--demo") if !io::stdin().is_terminal() || !io::stdout().is_terminal() => {
            println!("slactlib DEMO: GAME > WORK > DESKTOP (no LACT or writes)");
            Ok(())
        }
        Some("--demo") => tui::run(true),
        Some("--help") | Some("-h") => {
            println!("slactlib [setup|watch|inspect|doctor|backup|gaming|delay|--demo]\n  doctor  read-only local integration findings\n  backup  private snapshots; use backup --help\n  gaming status|approve|exclusive|restore [--apply]  review native gaming rules\n  delay [0..10]  show or set the GAME exit delay in seconds\n  --demo  in-memory example without LACT or writes");
            Ok(())
        }
        None | Some("setup") => tui::run(false),
        Some("watch") => watch(),
        Some("inspect") => inspect(),
        Some("doctor") => doctor(),
        _ => bail!("Usage: slactlib [setup|watch|inspect|--demo]"),
    }
}
