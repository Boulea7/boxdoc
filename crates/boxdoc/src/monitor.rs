//! The sampling loop shared by the TUI, `check` and `record`: keep a window of
//! samples per container and turn it into findings.

use crate::engine::{Engine, Facts, now_unix_ms};
use boxdoc_core::rules::{self, Context, Finding, Severity, Thresholds};
use boxdoc_core::sample::{Mode, Sample, Window};
use boxdoc_core::store::Store;
use color_eyre::eyre::Result;
use serde::Serialize;
use std::collections::HashMap;

/// 30 samples at the default 2 s interval = one minute of lead-up.
pub const WINDOW_SAMPLES: usize = 30;
const RESTART_LOOP_WINDOW_MS: u64 = 10 * 60 * 1000;
const KEEP_STALE_WINDOW_MS: u64 = 2 * 60 * 1000;

/// What the UI and `check` show for one container.
#[derive(Debug, Clone, PartialEq, Serialize, schemars::JsonSchema)]
pub struct Report {
    #[serde(flatten)]
    pub facts: Facts,
    /// CPU use as % of one core, averaged over the last two samples.
    pub cpu_pct: Option<f64>,
    pub mem_bytes: Option<u64>,
    pub worst: Severity,
    pub findings: Vec<Finding>,
    /// Memory over the window, oldest first (for sparklines).
    #[serde(skip)]
    pub mem_history: Vec<u64>,
}

pub struct Monitor {
    pub engine: Engine,
    windows: HashMap<String, Window>,
    pub thresholds: Thresholds,
    /// Optional, for restart-loop detection (needs `boxdoc record`).
    store: Option<Store>,
}

impl Monitor {
    pub fn new(engine: Engine, store: Option<Store>) -> Self {
        Self { engine, windows: HashMap::new(), thresholds: Thresholds::default(), store }
    }

    pub fn mode(&self) -> Mode {
        self.engine.mode()
    }

    /// The window for a container, if we've sampled it.
    pub fn window(&self, id: &str) -> Option<&Window> {
        self.windows.get(id)
    }

    /// Sample every container once and return reports, worst first.
    /// Stopped containers are included when `all` is set (they have no samples).
    pub async fn tick(&mut self, all: bool) -> Result<Vec<Report>> {
        let facts = self.engine.containers(all).await?;
        let running: Vec<&Facts> = facts.iter().filter(|fact| fact.running).collect();
        let samples =
            futures_util::future::join_all(running.iter().map(|fact| self.engine.sample(fact))).await;
        for (fact, sample) in running.iter().zip(samples) {
            if let Ok(sample) = sample {
                self.windows
                    .entry(fact.id.clone())
                    .or_insert_with(|| Window::new(WINDOW_SAMPLES))
                    .push(sample);
            }
        }
        // Forget containers that are gone, but keep a recently-active window for
        // a while: the recorder needs the lead-up of a container that just died,
        // even if this tick ran before its `die` event was handled.
        let cutoff = now_unix_ms().saturating_sub(KEEP_STALE_WINDOW_MS);
        self.windows.retain(|id, window| {
            facts.iter().any(|fact| &fact.id == id && fact.running)
                || window.last().is_some_and(|sample| sample.unix_ts_ms >= cutoff)
        });

        let mut reports: Vec<Report> = facts.into_iter().map(|fact| self.report(fact)).collect();
        reports.sort_by(|report_one, report_two| {
            report_two
                .worst
                .cmp(&report_one.worst)
                .then_with(|| report_one.facts.name.cmp(&report_two.facts.name))
        });
        Ok(reports)
    }

    fn report(&self, facts: Facts) -> Report {
        let empty = Window::new(2);
        let window = self.windows.get(&facts.id).unwrap_or(&empty);
        let recent_deaths = self
            .store
            .as_ref()
            .and_then(|s| {
                s.deaths_since(&facts.name, now_unix_ms().saturating_sub(RESTART_LOOP_WINDOW_MS)).ok()
            })
            .unwrap_or(0);
        let ctx = Context {
            window,
            limits: facts.limits,
            running: facts.running,
            recent_deaths,
            thresholds: self.thresholds,
        };
        let mut findings = rules::evaluate(&ctx);
        if facts.health.as_deref() == Some("unhealthy") {
            findings.insert(0, unhealthy_finding());
        }
        let samples: Vec<&Sample> = window.iter().collect();
        Report {
            cpu_pct: cpu_pct(&samples),
            mem_bytes: window.last().and_then(|sample| sample.mem_bytes),
            worst: rules::worst(&findings),
            mem_history: samples.iter().filter_map(|sample| sample.mem_bytes).collect(),
            findings,
            facts,
        }
    }
}

fn unhealthy_finding() -> Finding {
    Finding {
        rule: "healthcheck-failing".into(),
        severity: Severity::Crit,
        title: "Healthcheck is failing".into(),
        detail: "The engine reports this container as unhealthy.".into(),
        fix: "Run `docker inspect --format '{{json .State.Health}}' <name>` to see the probe output.".into(),
    }
}

fn cpu_pct(samples: &[&Sample]) -> Option<f64> {
    let [.., a, b] = samples else { return None };
    let (a_counter, b_counter) = (a.cpu?, b.cpu?);
    let wall_ns = b
        .unix_ts_ms
        .checked_sub(a.unix_ts_ms)
        .filter(|time_elapsed_between_samples| *time_elapsed_between_samples > 0)? as f64
        * 1e6;
    Some(b_counter.usage_ns.saturating_sub(a_counter.usage_ns) as f64 / wall_ns * 100.0)
}

#[cfg(test)]
mod tests {
    use super::*;
    use boxdoc_core::sample::CpuCounters;

    #[test]
    fn cpu_percent_of_one_core() {
        let a = Sample { unix_ts_ms: 0, cpu: Some(CpuCounters::default()), ..Default::default() };
        // 0.5 s of CPU in 1 s = 50%.
        let b = Sample {
            unix_ts_ms: 1000,
            cpu: Some(CpuCounters { usage_ns: 500_000_000, ..Default::default() }),
            ..Default::default()
        };
        assert_eq!(cpu_pct(&[&a, &b]), Some(50.0));
        assert_eq!(cpu_pct(&[&a]), None);
    }
}
