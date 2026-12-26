use anyhow::{bail, Context, Result};
use slactlib::{
    config::{self, Lock, Settings},
    watch::{self, Options},
};

fn main() -> Result<()> {
    let mut options = Options::default();
    let mut settings = Settings {
        steam: true,
        ..Settings::default()
    };
    let mut args = std::env::args().skip(1);
    let mut rules = false;
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "--dry-run" => options.dry_run = true,
            "--fallback" => options.fallback = true,
            "--configured" => options.configured = true,
            "--manual-only" => {
                options.manual_only = true;
                rules = true;
            }
            "--seconds" => {
                options.seconds = Some(
                    args.next()
                        .context("Нужно число секунд")?
                        .parse()
                        .context("Некорректное число секунд")?,
                )
            }
            "--game" => {
                settings
                    .games
                    .push(args.next().context("Нужно имя процесса")?);
                rules = true;
            }
            "--work" => {
                settings
                    .work
                    .push(args.next().context("Нужно имя процесса")?);
                settings.work_enabled = true;
                rules = true;
            }
            "--help" => {
                println!("slactlib-watch [--dry-run [--configured | --game NAME | --work NAME | --manual-only] [--seconds N]] [--fallback]");
                return Ok(());
            }
            _ => bail!("Неизвестный параметр: {arg}"),
        }
    }
    if options.configured && rules {
        bail!("--configured cannot be combined with CLI rules");
    }
    if !options.dry_run && (rules || options.configured || options.seconds.is_some()) {
        bail!("Правила и длительность CLI доступны только в dry-run");
    }
    if options.dry_run {
        if options.configured {
            settings = config::load(&config::directory()?)?;
        }
        return watch::run(settings, options);
    }
    let dir = config::directory()?;
    let _lock = Lock::acquire(&dir)?;
    watch::run(config::load(&dir)?, options)
}
