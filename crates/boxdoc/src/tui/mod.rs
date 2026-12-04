//! The terminal UI.
//!
//! Threads: a tokio task samples containers in the background and sends
//! updates over a channel; the main thread owns the terminal, reads keys and
//! redraws. Sampling (network I/O, ~100 ms per tick) therefore never blocks
//! key handling.
//!
//! Structure (the Elm pattern): a key becomes an `Action`, `App::apply`
//! changes state, and `ui::render` draws it.

mod app;
mod ui;

use crate::monitor::{Monitor, Report};
use app::{App, Theme, map_key};
use boxdoc_core::store::Store;
use color_eyre::eyre::Result;
use jiff::tz::TimeZone;
use ratatui::crossterm::event::{self, Event, KeyEventKind};
use std::path::{Path, PathBuf};
use std::sync::mpsc;
use std::time::{Duration, Instant};

enum Update {
    Reports(Vec<Report>),
    Error(String),
}

const CRASH_REFRESH: Duration = Duration::from_secs(2);

pub fn run(
    rt: &tokio::runtime::Runtime,
    mut monitor: Monitor,
    db_path: PathBuf,
    interval: Duration,
) -> Result<()> {
    let mut app = App::new(monitor.engine.host.clone(), monitor.mode(), Theme::from_env());
    let time_zone = TimeZone::try_system().ok();
    let (mpsc_sender, mpsc_receiver) = mpsc::channel();
    rt.spawn(async move {
        loop {
            let update = match monitor.tick(false).await {
                Ok(reports) => Update::Reports(reports),
                Err(error) => Update::Error(error.to_string()),
            };
            if mpsc_sender.send(update).is_err() {
                break; // the UI has exited
            }
            tokio::time::sleep(interval).await;
        }
    });

    let mut store: Option<Store> = None;
    let mut loaded_crash: Option<i64> = None;
    let mut last_refresh: Option<Instant> = None;

    // `ratatui::run` sets up the terminal, restores it afterwards and installs
    // a panic hook that restores it on a crash too.
    ratatui::run(|terminal| -> Result<()> {
        while !app.should_quit {
            for update in mpsc_receiver.try_iter() {
                match update {
                    Update::Reports(reports) => {
                        app.set_reports(reports);
                        app.error = None;
                    }
                    Update::Error(error) => app.error = Some(error),
                }
            }
            if last_refresh.is_none_or(|time| time.elapsed() >= CRASH_REFRESH) {
                refresh_crashes(&mut app, &mut store, &db_path);
                loaded_crash = None; // re-read the detail in case it was pruned
                last_refresh = Some(Instant::now());
            }
            if app.selected_crash_id() != loaded_crash {
                loaded_crash = app.selected_crash_id();
                app.crash_detail = match (&store, loaded_crash) {
                    (Some(sample), Some(id)) => sample.get(id).ok().flatten(),
                    _ => None,
                };
            }

            terminal.draw(|frame| ui::render(frame, &mut app, time_zone.as_ref()))?;

            if event::poll(Duration::from_millis(250))?
                && let Event::Key(key) = event::read()?
                && key.kind == KeyEventKind::Press
                && let Some(action) = map_key(key)
            {
                app.apply(action);
            }
        }
        Ok(())
    })
}

/// Open the database lazily: it only exists once `boxdoc record` has run, and
/// the TUI must never create it (that would hide the "start the recorder" hint).
fn refresh_crashes(app: &mut App, store: &mut Option<Store>, path: &Path) {
    if store.is_none() && path.exists() {
        *store = Store::open(path).ok();
    }
    app.recorder_seen = store.is_some();
    if let Some(sample) = store {
        match sample.list(500) {
            Ok(list) => app.set_crashes(list),
            Err(error) => app.error = Some(format!("reading crash history: {error}")),
        }
    }
}
