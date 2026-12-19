#![forbid(unsafe_code)]
mod logging;
macro_rules! diagnostic {
    ($($arg:tt)*) => {{let _=crate::logging::write(format_args!($($arg)*));}};
}
mod codes;
mod config;
mod daemon;
#[cfg(feature = "gui")]
mod gui;
mod icons;
mod inject;
mod render;
use anyhow::Result;
use clap::{Parser, Subcommand};
use config::{Binding, Config, Profile};
use logilinux::{Keypad, Region};
#[derive(Parser)]
#[command(version)]
struct Args {
    #[arg(short, long)]
    verbose: bool,
    #[arg(long)]
    no_log_file: bool,
    #[command(subcommand)]
    command: Action,
}
#[derive(Subcommand)]
enum Action {
    Gui,
    Run,
    InstallKwin,
    PaintTest,
    Check,
}
fn paint(device: &mut Keypad, tiles: &[Vec<u8>]) -> Result<()> {
    for (i, tile) in tiles.iter().enumerate() {
        device.display(Region::key(i as u8)?, tile)?;
    }
    Ok(())
}
fn main() -> Result<()> {
    let args = Args::parse();
    if !args.no_log_file && !matches!(args.command, Action::Check) {
        logging::init();
    }
    if args.verbose {
        diagnostic!("Logimap {} starting", env!("CARGO_PKG_VERSION"));
    }
    let path = config::path()?;
    match args.command {
        Action::InstallKwin => daemon::install(&zbus::blocking::Connection::session()?),
        Action::PaintTest => {
            let mut p = Profile::default();
            for i in 0..9 {
                p.keys.insert(
                    format!("GRID_{i}"),
                    Binding {
                        title: format!("Key {}", i + 1),
                        ..Default::default()
                    },
                );
            }
            paint(&mut Keypad::open()?, &render::tiles(&p, 0)?)
        }
        Action::Check => {
            let cfg = Config::load(&path)?;
            let mut pages = 0;
            for profile in cfg.profiles.values() {
                for i in 0..profile.count() {
                    render::tiles(profile, i)?;
                    pages += 1;
                }
            }
            println!(
                "{} profiles, {pages} pages validated. Keypads {:?}, Dialpad interfaces {}",
                cfg.profiles.len(),
                logilinux::keypads()?,
                logilinux::dialpads().count()
            );
            Ok(())
        }
        action => {
            if !path.try_exists()? {
                Config::default().save(&path)?;
            }
            let cfg = Config::load(&path)?;
            if matches!(action, Action::Run) {
                return daemon::run(cfg, path);
            }
            #[cfg(feature = "gui")]
            return gui::run(cfg, path);
            #[cfg(not(feature = "gui"))]
            anyhow::bail!("rebuild with GUI support")
        }
    }
}
