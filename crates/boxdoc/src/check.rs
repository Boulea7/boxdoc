//! `boxdoc check`: one-shot, non-interactive diagnosis for scripts and CI.
//!
//! Exit codes (documented in the README, part of the public interface):
//! 0 = everything OK (INFO findings allowed), 1 = warnings, 2 = critical,
//! 3 = could not reach the engine (set in main.rs).

use crate::monitor::{Monitor, Report};
use boxdoc_core::SCHEMA_VERSION;
use boxdoc_core::rules::{Severity, bytes};
use boxdoc_core::sample::Mode;
use color_eyre::eyre::Result;
use serde::Serialize;
use std::io::Write;
use std::time::Duration;

#[derive(Serialize, schemars::JsonSchema)]
struct JsonOutput<'a> {
    #[schemars(extend("const" = SCHEMA_VERSION))]
    schema_version: u32,
    boxdoc_version: &'static str,
    /// Which engine was checked, e.g. `unix:///var/run/docker.sock`.
    host: &'a str,
    mode: Mode,
    worst: Severity,
    containers: &'a [Report],
}

pub async fn run(
    monitor: &mut Monitor,
    json: bool,
    all: bool,
    samples: usize,
    interval: Duration,
) -> Result<i32> {
    // Rates need at least two samples.
    let mut reports = monitor.tick(all).await?;
    for _ in 1..samples.max(2) {
        tokio::time::sleep(interval).await;
        reports = monitor.tick(all).await?;
    }
    let worst = reports.iter().map(|report| report.worst).max().unwrap_or(Severity::Ok);

    let mut out = std::io::stdout().lock();
    if json {
        let doc = JsonOutput {
            schema_version: SCHEMA_VERSION,
            boxdoc_version: env!("CARGO_PKG_VERSION"),
            host: &monitor.engine.host,
            mode: monitor.mode(),
            worst,
            containers: &reports,
        };
        serde_json::to_writer_pretty(&mut out, &doc)?;
        writeln!(out)?;
    } else {
        write_text(&mut out, &reports, monitor.mode())?;
    }
    Ok(exit_code(worst))
}

pub fn exit_code(worst: Severity) -> i32 {
    match worst {
        Severity::Ok | Severity::Info => 0,
        Severity::Warn => 1,
        Severity::Crit => 2,
    }
}

pub fn write_text(out: &mut impl Write, reports: &[Report], mode: Mode) -> std::io::Result<()> {
    if mode == Mode::Api {
        writeln!(
            out,
            "note: API-only mode (no local cgroup v2), so OOM-kill counts and pressure are unavailable.\n"
        )?;
    }
    if reports.is_empty() {
        writeln!(out, "No containers found.")?;
    }
    for report in reports {
        let mem = match (report.mem_bytes, report.facts.limits.memory_bytes) {
            (Some(memory_usage), Some(l)) => format!("{} / {}", bytes(memory_usage), bytes(l)),
            (Some(memory_usage), None) => format!("{} / no limit", bytes(memory_usage)),
            _ => "-".into(),
        };
        let cpu = report.cpu_pct.map_or("-".into(), |c| format!("{c:.0}%"));
        writeln!(
            out,
            "{:<4}  {:<24} {:<10} cpu {:>5}  mem {}",
            report.worst.tag(),
            report.facts.name,
            report.facts.status,
            cpu,
            mem
        )?;
        for f in &report.findings {
            writeln!(out, "      [{}] {}", f.severity.tag(), f.title)?;
            writeln!(out, "             {}", f.detail)?;
            writeln!(out, "             fix: {}", f.fix)?;
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::engine::Facts;
    use boxdoc_core::rules::Finding;
    use boxdoc_core::sample::Limits;
    use schemars::generate::SchemaSettings;
    use std::path::Path;

    #[test]
    fn check_schema_matches_file() {
        let schema = SchemaSettings::draft2020_12()
            .for_serialize()
            .into_generator()
            .into_root_schema_for::<JsonOutput<'_>>()
            .to_value();
        let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../schema/check.schema.json");

        if matches!(std::env::var("UPDATE_CHECK_SCHEMA").as_deref(), Ok("1")) {
            let document = serde_json::to_string_pretty(&schema).unwrap();
            std::fs::write(path, format!("{document}\n")).unwrap();
        } else {
            let file = std::fs::File::open(path).expect("open schema/check.schema.json");
            let committed: serde_json::Value = serde_json::from_reader(file).unwrap();
            assert_eq!(
                schema, committed,
                concat!(
                    "Review SCHEMA_VERSION if the output contract changed. ",
                    "Regenerate with UPDATE_CHECK_SCHEMA=1 cargo test -p boxdoc check_schema_matches_file."
                )
            );
        }
    }

    #[test]
    fn text_output_is_readable() {
        let report = Report {
            facts: Facts {
                name: "api".into(),
                status: "running".into(),
                limits: Limits { memory_bytes: Some(512 << 20), cpus: Some(1.0) },
                ..Default::default()
            },
            cpu_pct: Some(97.0),
            mem_bytes: Some(500 << 20),
            worst: Severity::Warn,
            findings: vec![Finding {
                rule: "memory-near-limit".into(),
                severity: Severity::Warn,
                title: "Close to its memory limit".into(),
                detail: "Using 500.0 MiB of 512.0 MiB (98%).".into(),
                fix: "Raise --memory.".into(),
            }],
            mem_history: vec![],
        };
        let mut buf = Vec::new();
        write_text(&mut buf, &[report], Mode::Cgroup).unwrap();
        let text = String::from_utf8(buf).unwrap();
        assert_eq!(
            text,
            "WARN  api                      running    cpu   97%  mem 500.0 MiB / 512.0 MiB\n      \
             [WARN] Close to its memory limit\n             Using 500.0 MiB of 512.0 MiB (98%).\n             \
             fix: Raise --memory.\n"
        );
        assert_eq!(exit_code(Severity::Info), 0);
        assert_eq!(exit_code(Severity::Crit), 2);
    }
}
