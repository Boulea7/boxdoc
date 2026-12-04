//! boxdoc: why is my container slow, and why did it die?

mod check;
mod config;
mod engine;
mod log_capture;
mod monitor;
mod record;
mod tui;

use boxdoc_core::report::{local, markdown};
use boxdoc_core::rules::Thresholds;
use boxdoc_core::store::Store;
use clap::{Parser, Subcommand};
use color_eyre::eyre::{Result, WrapErr, eyre};
use jiff::tz::TimeZone;
use std::io::IsTerminal;
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::time::Duration;

#[derive(Parser)]
#[command(
    version,
    about = "Why is my container slow, and why did it die?",
    long_about = "A container doctor and crash black box for Docker and Podman.\n\n\
                  Run with no command to open the TUI. Connects like the docker CLI \
                  (DOCKER_HOST, then the current docker context). boxdoc is read-only: \
                  it never starts, stops or changes containers.",
    after_help = "Examples:\n  boxdoc                     open the TUI\n  boxdoc check --json        \
                  one-shot diagnosis for scripts and CI\n  boxdoc record              run the crash recorder\n  \
                  boxdoc report 12           Markdown post-mortem of crash #12"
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

    /// Directory for crash history [default: your platform's data directory].
    #[arg(long, global = true, env = "BOXDOC_DATA_DIR")]
    data_dir: Option<PathBuf>,

    /// Diagnosis configuration file [default: config.toml in your platform's config directory].
    #[arg(long, global = true, env = "BOXDOC_CONFIG", value_name = "PATH")]
    config: Option<PathBuf>,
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
    /// Run the crash recorder (the "black box") until stopped.
    Record {
        /// Don't capture log lines (they can contain secrets).
        #[arg(long)]
        no_logs: bool,
        /// Log lines to keep per crash.
        #[arg(long, default_value_t = 100)]
        log_lines: usize,
        /// Crashes to keep per container; older ones are deleted.
        #[arg(long, default_value_t = 50)]
        keep: usize,
        /// Also record clean exits and graceful stops.
        #[arg(long)]
        all_exits: bool,
    },
    /// List recorded crashes, newest first.
    Crashes {
        #[arg(long)]
        json: bool,
        #[arg(long, default_value_t = 20)]
        limit: usize,
    },
    /// Print a Markdown post-mortem of a recorded crash.
    Report {
        /// Crash number, from `boxdoc crashes`.
        id: i64,
    },
    /// Print where boxdoc reads configuration and stores its data.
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
        // `boxdoc check | head` closes our stdout early; that is not an error here.
        Err(error) if is_broken_pipe(&error) => ExitCode::SUCCESS, // e.g. `boxdoc report 12 | head`
        Err(error) => {
            eprintln!("error: {error:#}");
            ExitCode::from(3)
        }
    }
}

/// True if the error (anywhere in its chain) is a write to a closed pipe.
fn is_broken_pipe(error: &color_eyre::eyre::Report) -> bool {
    error.chain().any(|cause| {
        cause.downcast_ref::<std::io::Error>().is_some_and(|io| io.kind() == std::io::ErrorKind::BrokenPipe)
            || cause
                .downcast_ref::<serde_json::Error>()
                .and_then(|json| json.io_error_kind())
                .is_some_and(|kind| kind == std::io::ErrorKind::BrokenPipe)
    })
}

fn run(cli: Cli) -> Result<ExitCode> {
    let db_path = database_path(cli.data_dir.as_deref())?;
    let interval = Duration::from_secs_f64(cli.interval);
    let tokio_runtime = tokio::runtime::Runtime::new()?;
    let load_thresholds = || config::load(cli.config.as_deref());

    // With no command: the TUI if we're in a terminal, else behave like `check`
    // so `boxdoc | less` or a cron job still gets useful output.
    let command = match cli.command {
        Some(command) => command,
        None if std::io::stdout().is_terminal() => {
            let monitor = tokio_runtime.block_on(connect(cli.podman, &db_path, true, load_thresholds()?))?;
            tui::run(&tokio_runtime, monitor, db_path, interval)?;
            return Ok(ExitCode::SUCCESS);
        }
        None => Command::Check { json: false, all: false, samples: 2 },
    };

    match command {
        Command::Check { json, all, samples } => {
            let mut monitor =
                tokio_runtime.block_on(connect(cli.podman, &db_path, true, load_thresholds()?))?;
            let code = tokio_runtime.block_on(check::run(&mut monitor, json, all, samples, interval))?;
            Ok(ExitCode::from(code as u8))
        }
        Command::Record { no_logs, log_lines, keep, all_exits } => {
            let thresholds = load_thresholds()?;
            let store = Store::open(&db_path).wrap_err_with(|| format!("opening {}", db_path.display()))?;
            let monitor = tokio_runtime.block_on(connect(cli.podman, &db_path, false, thresholds))?;
            let opts = record::Options { interval, log_lines, capture_logs: !no_logs, keep, all_exits };
            tokio_runtime.block_on(record::run(monitor, store, opts))?;
            Ok(ExitCode::SUCCESS)
        }
        Command::Crashes { json, limit } => {
            let list = open_existing(&db_path)?.list(limit)?;
            if json {
                println!("{}", serde_json::to_string_pretty(&list)?);
            } else if list.is_empty() {
                println!("No crashes recorded.");
            } else {
                let time_zone = TimeZone::system();
                for crash in &list {
                    let when = local(crash.unix_ts_ms, &time_zone, true);
                    println!(
                        "#{:<5} {when}  {:<24} exit {:<4} {}",
                        crash.id,
                        crash.name,
                        crash.exit_code,
                        crash.reason.summary()
                    );
                }
            }
            Ok(ExitCode::SUCCESS)
        }
        Command::Report { id } => {
            let crash = open_existing(&db_path)?
                .get(id)?
                .ok_or_else(|| eyre!("no crash #{id}; see `boxdoc crashes`"))?;
            print!("{}", markdown(&crash));
            Ok(ExitCode::SUCCESS)
        }
        Command::Paths => {
            println!("crash database: {}", db_path.display());
            if let Some(path) = config::path(cli.config.as_deref()) {
                println!("config file: {}", path.display());
            }
            Ok(ExitCode::SUCCESS)
        }
    }
}

async fn connect(
    podman: bool,
    db_path: &Path,
    with_history: bool,
    thresholds: Thresholds,
) -> Result<monitor::Monitor> {
    let engine = engine::Engine::connect(podman).await?;
    // Restart-loop detection reads the recorder's database, if there is one.
    let store = (with_history && db_path.exists()).then(|| Store::open(db_path).ok()).flatten();
    Ok(monitor::Monitor::new(engine, store, thresholds))
}

fn open_existing(path: &Path) -> Result<Store> {
    if !path.exists() {
        return Err(eyre!("no crash history at {}; start the recorder with `boxdoc record`", path.display()));
    }
    Ok(Store::open(path)?)
}

fn database_path(data_dir: Option<&Path>) -> Result<PathBuf> {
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
