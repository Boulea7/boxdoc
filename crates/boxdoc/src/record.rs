//! `boxdoc record`: the black box. Samples every running container and, when
//! one dies, saves the exit reason, the last minute of samples and the log tail.
//!
//! Event order for an OOM kill is `oom` then `die`; for `docker stop` it is
//! `kill` (signal 15), possibly `kill` (signal 9) on timeout, then `die`. We
//! remember the recent `oom`/`kill` events per container so the `die` handler
//! can tell these cases apart (see `boxdoc_core::exit`).

use crate::engine::{Engine, Facts, now_unix_ms};
use crate::log_capture::LogCapture;
use crate::monitor::Monitor;
use bollard::models::EventMessage;
use bollard::query_parameters::EventsOptions;
use boxdoc_core::exit::{ExitFacts, ExitReason, classify};
use boxdoc_core::report::utc;
use boxdoc_core::rules::{self, Context};
use boxdoc_core::sample::Window;
use boxdoc_core::store::{Crash, Store};
use color_eyre::eyre::Result;
use futures_util::StreamExt;
use std::collections::HashMap;
use std::time::Duration;

pub struct Options {
    pub interval: Duration,
    pub log_lines: usize,
    pub capture_logs: bool,
    /// Keep this many crashes per container.
    pub keep: usize,
    /// Also record clean exits and graceful stops.
    pub all_exits: bool,
}

/// `oom`/`kill` events seen recently, per container id.
#[derive(Default)]
struct Recent {
    oom_at_ms: Option<u64>,
    kill: Option<(i64, u64)>,
}

/// How many 500 ms re-checks to make before calling an exit-137 death unexplained.
const OOM_GRACE_POLLS: u32 = 6; // 3 s
const OOM_MATCH_MS: u64 = 10_000;
const KILL_MATCH_MS: u64 = 30_000;

pub async fn run(mut monitor: Monitor, store: Store, opts: Options) -> Result<()> {
    log(&format!(
        "recording crashes from {} ({:?} mode); Ctrl-C to stop",
        monitor.engine.host,
        monitor.mode()
    ));
    // A clone of the client, so the event stream doesn't borrow `monitor`.
    let docker = monitor.engine.docker.clone();
    let follow_logs = opts.capture_logs && opts.log_lines > 0;
    let mut last_event_s = now_unix_ms() / 1000;
    let mut events = docker.events(Some(events_options(last_event_s, follow_logs))).boxed();
    let mut ticker = tokio::time::interval(opts.interval);
    ticker.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
    let mut recent: HashMap<String, Recent> = HashMap::new();
    let mut captures = HashMap::new();
    let shutdown = shutdown_signal();
    tokio::pin!(shutdown);

    loop {
        tokio::select! {
            _ = &mut shutdown => {
                log("stopping");
                return Ok(());
            }
            _ = ticker.tick() => {
                match monitor.tick(false).await {
                    Ok(reports) if follow_logs => {
                        for report in reports {
                            follow(&monitor.engine, &report.facts, opts.log_lines, &mut captures);
                        }
                    }
                    Ok(_) => {}
                    Err(error) => log(&format!("sampling failed: {error}")),
                }
            }
            event = events.next() => match event {
                Some(Ok(event)) => {
                    last_event_s = event.time.map_or(last_event_s, |t| t as u64);
                    if let Err(error) = handle(&monitor, &store, &opts, &mut recent, &mut captures, event).await {
                        log(&format!("failed to record event: {error}"));
                    }
                }
                // The engine restarted or the connection dropped: reconnect and
                // resume from the last event time so nothing is missed.
                Some(Err(_)) | None => {
                    log("event stream ended; reconnecting in 2 s");
                    tokio::time::sleep(Duration::from_secs(2)).await;
                    events = docker.events(Some(events_options(last_event_s, follow_logs))).boxed();
                }
            }
        }
    }
}

fn events_options(since_s: u64, follow_logs: bool) -> EventsOptions {
    let mut actions = vec!["die".into(), "oom".into(), "kill".into()];
    if follow_logs {
        actions.extend(["start".into(), "destroy".into()]);
    }
    let filters =
        HashMap::from([("type".to_string(), vec!["container".to_string()]), ("event".to_string(), actions)]);
    EventsOptions { since: Some(since_s.to_string()), until: None, filters: Some(filters) }
}

fn follow(engine: &Engine, facts: &Facts, lines: usize, captures: &mut HashMap<String, LogCapture>) {
    if facts.auto_remove && facts.running {
        captures
            .entry(facts.id.clone())
            .and_modify(|capture| capture.restart_if_finished(&engine.docker, &facts.id, lines))
            .or_insert_with(|| LogCapture::start(&engine.docker, &facts.id, lines));
    }
}

async fn handle(
    monitor: &Monitor,
    store: &Store,
    opts: &Options,
    recent: &mut HashMap<String, Recent>,
    captures: &mut HashMap<String, LogCapture>,
    event: EventMessage,
) -> Result<()> {
    let Some(actor) = event.actor else { return Ok(()) };
    let Some(id) = actor.id else { return Ok(()) };
    let attrs = actor.attributes.unwrap_or_default();
    let at_ms = event.time_nano.map(|nano| (nano / 1_000_000) as u64).unwrap_or_else(now_unix_ms);

    match event.action.as_deref() {
        Some("start") if opts.capture_logs && opts.log_lines > 0 => {
            if !captures.contains_key(&id)
                && let Ok(facts) = monitor.engine.inspect(&id).await
            {
                follow(&monitor.engine, &facts, opts.log_lines, captures);
            }
        }
        Some("destroy") => {
            captures.remove(&id);
        }
        Some("oom") => recent.entry(id).or_default().oom_at_ms = Some(at_ms),
        Some("kill") => {
            let signal = attrs.get("signal").and_then(|signal| signal.parse().ok()).unwrap_or(0);
            recent.entry(id).or_default().kill = Some((signal, at_ms));
        }
        Some("die") => {
            let seen = recent.remove(&id).unwrap_or_default();
            let capture = captures.remove(&id);
            // Fetch logs and inspect at the same time, straight away: with
            // `--rm` the container and its logs disappear moments after `die`.
            let (inspect, logs) = tokio::join!(monitor.engine.inspect(&id), async {
                if opts.capture_logs {
                    monitor.engine.log_tail(&id, opts.log_lines).await
                } else {
                    Vec::new()
                }
            });
            let mut inspect = inspect.ok();
            let exit_code = attrs
                .get("exitCode")
                .and_then(|c| c.parse().ok())
                .or_else(|| inspect.as_ref().and_then(|f| f.exit_code))
                .unwrap_or(-1);
            let mut facts = ExitFacts {
                exit_code,
                oom_killed: inspect.as_ref().is_some_and(|f| f.oom_killed),
                saw_oom_event: seen.oom_at_ms.is_some_and(|t| at_ms.saturating_sub(t) <= OOM_MATCH_MS),
                engine_kill_signal: seen
                    .kill
                    .filter(|(_, t)| at_ms.saturating_sub(*t) <= KILL_MATCH_MS)
                    .map(|(sig, _)| sig),
            };
            // On cgroup v2 the OOM notification can reach Docker just *after* the exit,
            // so an OOM kill first looks like an unexplained SIGKILL. Wait briefly and
            // re-inspect before settling on that verdict.
            if classify(facts) == ExitReason::UnexplainedSigkill {
                for _ in 0..OOM_GRACE_POLLS {
                    tokio::time::sleep(Duration::from_millis(500)).await;
                    if let Ok(again) = monitor.engine.inspect(&id).await
                        && again.oom_killed
                    {
                        facts.oom_killed = true;
                        inspect = Some(again);
                        break;
                    }
                }
            }
            let reason = classify(facts);
            let name = attrs.get("name").cloned().unwrap_or_else(|| id.chars().take(12).collect());
            if !reason.is_crash() && !opts.all_exits {
                log(&format!("{name}: {} (not recorded)", reason.summary()));
                return Ok(());
            }
            let logs = match capture {
                Some(capture) if logs.is_empty() => capture.finish().await,
                _ => logs,
            };

            let empty = Window::new(2);
            let window = monitor.window(&id).unwrap_or(&empty);
            let limits = inspect.as_ref().map(|f| f.limits).unwrap_or_default();
            let ctx = Context {
                window,
                limits,
                running: false,
                recent_deaths: store.deaths_since(&name, at_ms.saturating_sub(600_000))? + 1,
                thresholds: monitor.thresholds,
            };
            let crash = Crash {
                id: 0,
                unix_ts_ms: at_ms,
                container_id: id.clone(),
                image: attrs.get("image").cloned().unwrap_or_default(),
                name: name.clone(),
                facts,
                reason,
                limits,
                samples: window.to_vec(),
                findings: rules::evaluate(&ctx),
                logs,
            };
            let row = store.insert(&crash)?;
            store.prune(opts.keep)?;
            log(&format!("{name}: {} (recorded as #{row}; `boxdoc report {row}`)", reason.summary()));
        }
        _ => {}
    }
    Ok(())
}

fn log(msg: &str) {
    eprintln!("{} boxdoc: {msg}", utc(now_unix_ms()));
}

async fn shutdown_signal() {
    #[cfg(unix)]
    {
        let mut term = tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate())
            .expect("installing a SIGTERM handler");
        tokio::select! {
            _ = tokio::signal::ctrl_c() => {}
            _ = term.recv() => {}
        }
    }
    #[cfg(not(unix))]
    let _ = tokio::signal::ctrl_c().await;
}
