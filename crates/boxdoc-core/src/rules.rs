//! Diagnosis rules: a window of samples in, plain-English findings out.
//!
//! Every rule is a small pure function, which keeps them easy to test and easy
//! to contribute. Counters are cumulative, so rate rules compare the first and
//! last sample in the window instead of reading totals.
//!
//! The default thresholds are starting points chosen for this project, not
//! industry standards; they live in [`Thresholds`] so users can tune them.

use crate::sample::{Limits, Sample, Window};
use serde::{Deserialize, Serialize};

#[derive(
    Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize, schemars::JsonSchema,
)]
#[serde(rename_all = "snake_case")]
pub enum Severity {
    Ok,
    Info,
    Warn,
    Crit,
}

impl Severity {
    /// Text tag, so meaning never depends on colour alone.
    pub fn tag(self) -> &'static str {
        match self {
            Severity::Ok => "OK",
            Severity::Info => "INFO",
            Severity::Warn => "WARN",
            Severity::Crit => "CRIT",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, schemars::JsonSchema)]
pub struct Finding {
    /// Stable rule id, e.g. `cpu-throttle`. Part of the public JSON output.
    pub rule: String,
    pub severity: Severity,
    pub title: String,
    /// The numbers behind the verdict.
    pub detail: String,
    /// What to do about it.
    pub fix: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct Thresholds {
    /// Share of CPU periods throttled (0..1) that triggers a warning.
    pub throttle_warn: f64,
    pub throttle_crit: f64,
    /// Memory use as a share of the limit.
    pub mem_warn: f64,
    pub mem_crit: f64,
    /// PSI "some avg10" percentages.
    pub mem_pressure_warn: f64,
    pub io_pressure_warn: f64,
    /// Deaths inside the restart-loop window that count as a loop.
    pub restart_loop_deaths: usize,
}

impl Default for Thresholds {
    fn default() -> Self {
        Self {
            throttle_warn: 0.10,
            throttle_crit: 0.25,
            mem_warn: 0.90,
            mem_crit: 0.97,
            mem_pressure_warn: 10.0,
            io_pressure_warn: 25.0,
            restart_loop_deaths: 3,
        }
    }
}

/// Everything a rule may look at.
pub struct Context<'a> {
    pub window: &'a Window,
    pub limits: Limits,
    pub running: bool,
    /// Deaths recorded for this container in the last 10 minutes (needs the recorder).
    pub recent_deaths: usize,
    pub thresholds: Thresholds,
}

type Rule = fn(&Context) -> Option<Finding>;

const RULES: &[Rule] = &[
    cpu_throttle,
    memory_near_limit,
    oom_kill_inside,
    restart_loop,
    memory_pressure,
    io_pressure,
    no_memory_limit,
];

/// Run every rule; results are sorted worst first.
pub fn evaluate(ctx: &Context) -> Vec<Finding> {
    let mut findings: Vec<Finding> = RULES.iter().filter_map(|rule| rule(ctx)).collect();
    findings.sort_by_key(|finding| std::cmp::Reverse(finding.severity)); // stable: rule order breaks ties
    findings
}

/// The worst severity in a list, or `Ok` if there are no findings.
pub fn worst(findings: &[Finding]) -> Severity {
    findings.iter().map(|finding| finding.severity).max().unwrap_or(Severity::Ok)
}

fn finding(rule: &str, severity: Severity, title: String, detail: String, fix: &str) -> Finding {
    Finding { rule: rule.into(), severity, title, detail, fix: fix.into() }
}

/// First and last sample, only when there are two distinct points in time.
fn span(window: &Window) -> Option<(&Sample, &Sample)> {
    let (first, last) = (window.first()?, window.last()?);
    (last.unix_ts_ms > first.unix_ts_ms).then_some((first, last))
}

fn cpu_throttle(ctx: &Context) -> Option<Finding> {
    let (first, last) = span(ctx.window)?;
    let (first_cpu, last_cpu) = (first.cpu?, last.cpu?);
    let periods = last_cpu.periods.checked_sub(first_cpu.periods)?;
    if periods == 0 {
        return None; // no CPU limit, or idle
    }
    let throttled_periods = last_cpu.throttled_periods.saturating_sub(first_cpu.throttled_periods);
    let ratio = throttled_periods as f64 / periods as f64;
    let thresholds = &ctx.thresholds;
    if ratio < thresholds.throttle_warn {
        return None;
    }
    let severity = if ratio >= thresholds.throttle_crit { Severity::Crit } else { Severity::Warn };
    let window_secs = (last.unix_ts_ms - first.unix_ts_ms) as f64 / 1000.0;
    let used_cores = last_cpu.usage_ns.saturating_sub(first_cpu.usage_ns) as f64 / (window_secs * 1e9);
    let throttled_secs =
        last_cpu.total_throttled_ns.saturating_sub(first_cpu.total_throttled_ns) as f64 / 1e9;
    let limit = ctx.limits.cpus.map_or("?".to_string(), |cpus| format!("{cpus:.2}"));
    let detail = format!(
        "Throttled in {:.0}% of CPU periods over {window_secs:.0} s; paused for {throttled_secs:.1} s in total. \
         Average use {used_cores:.2} of {limit} CPUs.",
        ratio * 100.0
    );
    // Throttled while the *average* is well below the limit = short bursts hit the quota.
    let bursty = ctx.limits.cpus.is_some_and(|cpus| used_cores < 0.5 * cpus);
    Some(if bursty {
        finding(
            "cpu-throttle",
            severity,
            "Bursty: short spikes hit the CPU limit even though the average looks fine".into(),
            detail,
            "Raise --cpus, or cap worker threads/GOMAXPROCS to the limit so bursts fit inside the quota.",
        )
    } else {
        finding(
            "cpu-throttle",
            severity,
            "Hitting its CPU limit".into(),
            detail,
            "Raise --cpus or reduce the work done in this container.",
        )
    })
}

fn memory_near_limit(ctx: &Context) -> Option<Finding> {
    let latest = ctx.window.last()?;
    let used_bytes = latest.mem_bytes?;
    let limit_bytes = ctx.limits.memory_bytes?;
    let ratio = used_bytes as f64 / limit_bytes as f64;
    let thresholds = &ctx.thresholds;
    if ratio < thresholds.mem_warn {
        return None;
    }
    let severity = if ratio >= thresholds.mem_crit { Severity::Crit } else { Severity::Warn };
    let mut detail =
        format!("Using {} of {} ({:.0}%).", bytes(used_bytes), bytes(limit_bytes), ratio * 100.0);
    if let Some((first, last)) = span(ctx.window)
        && let (Some(first_events), Some(last_events)) = (first.mem_events, last.mem_events)
    {
        let reclaim = last_events.max.saturating_sub(first_events.max)
            + last_events.high.saturating_sub(first_events.high);
        if reclaim > 0 {
            detail.push_str(&format!(" The kernel had to reclaim memory {reclaim} times in this window."));
        }
    }
    Some(finding(
        "memory-near-limit",
        severity,
        "Close to its memory limit; next stop is an OOM kill".into(),
        detail,
        "Raise --memory, or find what is growing (caches, leaks, JVM heap not sized to the limit).",
    ))
}

fn oom_kill_inside(ctx: &Context) -> Option<Finding> {
    if !ctx.running {
        return None;
    }
    let (first, last) = span(ctx.window)?;
    let kills = last.mem_events?.oom_kill.saturating_sub(first.mem_events?.oom_kill);
    (kills > 0).then(|| {
        finding(
            "oom-kill-inside",
            Severity::Crit,
            "A process inside was OOM-killed, but the container kept running".into(),
            format!("{kills} OOM kill(s) in this window (memory.events oom_kill)."),
            "A worker or child process died silently. Raise --memory or lower the worker count.",
        )
    })
}

fn restart_loop(ctx: &Context) -> Option<Finding> {
    (ctx.recent_deaths >= ctx.thresholds.restart_loop_deaths).then(|| {
        finding(
            "restart-loop",
            Severity::Crit,
            "Restart loop".into(),
            format!("Died {} times in the last 10 minutes.", ctx.recent_deaths),
            "Open the Crashes tab to see the exit reason and last log lines of each death.",
        )
    })
}

fn memory_pressure(ctx: &Context) -> Option<Finding> {
    let stall_pct = ctx.window.last()?.pressure?.memory?;
    (stall_pct >= ctx.thresholds.mem_pressure_warn).then(|| {
        finding(
            "memory-pressure",
            Severity::Warn,
            "Stalling while waiting for memory".into(),
            format!("Tasks were stalled on memory {stall_pct:.1}% of the last 10 s (PSI)."),
            "The container is short of memory even without an OOM. Raise --memory.",
        )
    })
}

fn io_pressure(ctx: &Context) -> Option<Finding> {
    let stall_pct = ctx.window.last()?.pressure?.io?;
    (stall_pct >= ctx.thresholds.io_pressure_warn).then(|| {
        finding(
            "io-pressure",
            Severity::Warn,
            "Waiting on disk I/O".into(),
            format!("Tasks were stalled on I/O {stall_pct:.1}% of the last 10 s (PSI)."),
            "Check for heavy logging, swapping or a slow volume.",
        )
    })
}

fn no_memory_limit(ctx: &Context) -> Option<Finding> {
    (ctx.running && ctx.limits.memory_bytes.is_none()).then(|| {
        finding(
            "no-memory-limit",
            Severity::Info,
            "No memory limit".into(),
            "This container can use all host memory.".into(),
            "Set --memory so one container can't starve the others or trigger a host-wide OOM.",
        )
    })
}

/// Human-readable bytes using binary units, as `docker stats` does.
pub fn bytes(count: u64) -> String {
    const UNITS: [&str; 5] = ["B", "KiB", "MiB", "GiB", "TiB"];
    let mut value = count as f64;
    let mut unit_index = 0;
    while value >= 1024.0 && unit_index < UNITS.len() - 1 {
        value /= 1024.0;
        unit_index += 1;
    }
    if unit_index == 0 { format!("{count} B") } else { format!("{value:.1} {}", UNITS[unit_index]) }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::sample::{CpuCounters, MemoryEvents, Pressure};

    const MIB: u64 = 1024 * 1024;

    fn ctx(window: &Window, limits: Limits) -> Context<'_> {
        Context { window, limits, running: true, recent_deaths: 0, thresholds: Thresholds::default() }
    }

    fn cpu_sample(unix_ts_ms: u64, usage_ns: u64, periods: u64, throttled_periods: u64) -> Sample {
        Sample {
            unix_ts_ms,
            cpu: Some(CpuCounters {
                usage_ns,
                periods,
                throttled_periods,
                total_throttled_ns: throttled_periods * 1_000_000,
            }),
            ..Default::default()
        }
    }

    fn rules_of(findings: &[Finding]) -> Vec<&str> {
        findings.iter().map(|finding| finding.rule.as_str()).collect()
    }

    #[test]
    fn needs_two_samples_for_rates() {
        let mut window = Window::new(5);
        window.push(cpu_sample(0, 0, 100, 90));
        let findings = evaluate(&ctx(&window, Limits { memory_bytes: Some(MIB), cpus: Some(1.0) }));
        assert!(findings.is_empty());
    }

    #[test]
    fn steady_throttling_is_critical() {
        let mut window = Window::new(5);
        window.push(cpu_sample(0, 0, 0, 0));
        // 10 s, 100 periods, 40 throttled, using a full 1.0 CPU.
        window.push(cpu_sample(10_000, 10_000_000_000, 100, 40));
        let findings = evaluate(&ctx(&window, Limits { memory_bytes: Some(MIB), cpus: Some(1.0) }));
        assert_eq!(findings[0].rule, "cpu-throttle");
        assert_eq!(findings[0].severity, Severity::Crit);
        assert_eq!(findings[0].title, "Hitting its CPU limit");
    }

    #[test]
    fn throttling_with_low_average_is_bursty() {
        let mut window = Window::new(5);
        window.push(cpu_sample(0, 0, 0, 0));
        // 10 s at an average of 0.2 CPUs against a 2-CPU limit, yet 15% throttled.
        window.push(cpu_sample(10_000, 2_000_000_000, 100, 15));
        let findings = evaluate(&ctx(&window, Limits { memory_bytes: Some(MIB), cpus: Some(2.0) }));
        assert_eq!(findings[0].severity, Severity::Warn);
        assert!(findings[0].title.starts_with("Bursty"));
    }

    #[test]
    fn memory_near_limit_reports_reclaim() {
        let mut window = Window::new(5);
        window.push(Sample {
            unix_ts_ms: 0,
            mem_events: Some(MemoryEvents::default()),
            ..Default::default()
        });
        window.push(Sample {
            unix_ts_ms: 1000,
            mem_bytes: Some(98 * MIB),
            mem_events: Some(MemoryEvents { max: 4, ..Default::default() }),
            ..Default::default()
        });
        let findings = evaluate(&ctx(&window, Limits { memory_bytes: Some(100 * MIB), cpus: None }));
        let finding = findings.iter().find(|f| f.rule == "memory-near-limit").unwrap();
        assert_eq!(finding.severity, Severity::Crit);
        assert!(finding.detail.contains("98.0 MiB of 100.0 MiB (98%)"), "{}", finding.detail);
        assert!(finding.detail.contains("reclaim memory 4 times"));
    }

    #[test]
    fn oom_kill_while_running_is_flagged() {
        let mut window = Window::new(5);
        window.push(Sample {
            unix_ts_ms: 0,
            mem_events: Some(MemoryEvents::default()),
            ..Default::default()
        });
        window.push(Sample {
            unix_ts_ms: 1000,
            mem_events: Some(MemoryEvents { oom: 1, oom_kill: 1, ..Default::default() }),
            ..Default::default()
        });
        let findings = evaluate(&ctx(&window, Limits { memory_bytes: Some(MIB), cpus: None }));
        assert_eq!(rules_of(&findings), ["oom-kill-inside"]);
    }

    #[test]
    fn pressure_loop_and_missing_limit() {
        let mut window = Window::new(5);
        window.push(Sample {
            unix_ts_ms: 0,
            pressure: Some(Pressure { cpu: None, memory: Some(30.0), io: Some(50.0) }),
            ..Default::default()
        });
        let mut context = ctx(&window, Limits::default());
        context.recent_deaths = 3;
        let findings = evaluate(&context);
        assert_eq!(
            rules_of(&findings),
            ["restart-loop", "memory-pressure", "io-pressure", "no-memory-limit"]
        );
        assert_eq!(worst(&findings), Severity::Crit);
        assert_eq!(worst(&[]), Severity::Ok);
    }

    #[test]
    fn formats_bytes() {
        assert_eq!(bytes(512), "512 B");
        assert_eq!(bytes(1536), "1.5 KiB");
        assert_eq!(bytes(3 * 1024 * MIB), "3.0 GiB");
    }
}
