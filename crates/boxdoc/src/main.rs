//! boxdoc: why is my container slow, and why did it die?

mod check;
mod engine;
mod monitor;
mod tui;

use boxdoc_core::store::Store;
use clap::{Parser, Subcommand};
use color_eyre::eyre::{Result, eyre};
use std::io::IsTerminal;
use std::path::PathBuf;
use std::process::ExitCode;
use std::time::Duration;

#[derive(Parser)]
#[command(
    version,
    about = "Why is my container slow, and why did it die?",
    long_about = "A container doctor for Docker and Podman.\n\n\
                  Run with no command to open the TUI. Connects like the \
                  docker CLI (DOCKER_HOST, then the current docker context). boxdoc is read-only: \
                  it never starts, stops or changes containers.",
    after_help = "Examples:\n  boxdoc                     open the TUI\n  \
                  boxdoc check --json        the same, for scripts and CI"
)]
struct Cli {
    #[command(subcommand)]
    command: Option<Command>,

    /// Connect to Podman (auto-detects rootless and rootful sockets).
    #[arg(long, global = true)]
    podman: bool,

    /// Seconds between samples.
    #[arg(long, global = true, default_value_t = 2.0, value_parser = parse_interval)]
    interval: f64,

    /// Directory for boxdoc's data [default: your platform's data directory].
    #[arg(long, global = true, env = "BOXDOC_DATA_DIR")]
    data_dir: Option<PathBuf>,
}

#[derive(Subcommand)]
enum Command {
    /// Diagnose all containers once and exit.
    ///
    /// Exit status: 0 = OK, 1 = warnings, 2 = critical, 3 = could not run.
    Check {
        /// Print JSON (see `schema_version`) instead of text.
        #[arg(long)]
        json: bool,
        /// Include stopped containers.
        #[arg(long)]
        all: bool,
        /// Number of samples to take (at least 2, so rates can be computed).
        #[arg(long, default_value_t = 2)]
        samples: usize,
    },
    /// Print where boxdoc stores its data.
    Paths,
}

fn parse_interval(string: &str) -> Result<f64, String> {
    let value: f64 = string.parse().map_err(|_| format!("`{string}` is not a number"))?;
    if (0.5..=60.0).contains(&value) { Ok(value) } else { Err("must be between 0.5 and 60 seconds".into()) }
}

fn main() -> ExitCode {
    if let Err(error) = color_eyre::install() {
        eprintln!("{error:#}");
    }
    let cli = Cli::parse();
    match run(cli) {
        Ok(code) => code,
        Err(error) => {
            eprintln!("error: {error:#}");
            ExitCode::from(3)
        }
    }
}

fn run(cli: Cli) -> Result<ExitCode> {
    let db_path = database_path(cli.data_dir.as_deref())?;
    let interval = Duration::from_secs_f64(cli.interval);
    let toktio_runtime = tokio::runtime::Runtime::new()?;

    // With no command: the TUI if we're in a terminal, else behave like `check`
    // so `boxdoc | less` or a cron job still gets useful output.
    let command = match cli.command {
        Some(command) => command,
        None if std::io::stdout().is_terminal() => {
            let monitor = toktio_runtime.block_on(connect(cli.podman, &db_path))?;
            tui::run(&toktio_runtime, monitor, db_path, interval)?;
            return Ok(ExitCode::SUCCESS);
        }
        None => Command::Check { json: false, all: false, samples: 2 },
    };

    match command {
        Command::Check { json, all, samples } => {
            let mut monitor = toktio_runtime.block_on(connect(cli.podman, &db_path))?;
            let code = toktio_runtime.block_on(check::run(&mut monitor, json, all, samples, interval))?;
            Ok(ExitCode::from(code as u8))
        }
        Command::Paths => {
            println!("crash database: {}", db_path.display());
            Ok(ExitCode::SUCCESS)
        }
    }
}

async fn connect(podman: bool, db_path: &std::path::Path) -> Result<monitor::Monitor> {
    let engine = engine::Engine::connect(podman).await?;
    // Restart-loop detection reads the recorder's database, if there is one.
    let store = db_path.exists().then(|| Store::open(db_path).ok()).flatten();
    Ok(monitor::Monitor::new(engine, store))
}

fn database_path(data_dir: Option<&std::path::Path>) -> Result<PathBuf> {
    let dir = match data_dir {
        Some(data_dir) => data_dir.to_path_buf(),
        None => directories::ProjectDirs::from("", "", "boxdoc")
            .ok_or_else(|| eyre!("cannot find a home directory; pass --data-dir"))?
            .data_dir()
            .to_path_buf(),
    };
    Ok(dir.join("crashes.db"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use clap::CommandFactory;

    #[test]
    fn cli_is_well_formed() {
        Cli::command().debug_assert();
    }

    #[test]
    fn interval_is_validated() {
        assert_eq!(parse_interval("2"), Ok(2.0));
        assert!(parse_interval("0.1").is_err());
        assert!(parse_interval("abc").is_err());
    }
}
