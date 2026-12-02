//! Reading cgroup v2 interface files.
//!
//! File formats are documented in the kernel's `Documentation/admin-guide/cgroup-v2.rst`.
//! We find a container's cgroup from its main PID (`/proc/<pid>/cgroup`) rather than
//! guessing a path, because the path differs between Docker's systemd and cgroupfs
//! drivers, rootful Podman (`machine.slice`) and rootless Podman (`user.slice/...`).
//!
//! Both roots are configurable so tests can point them at a temporary directory.

use crate::sample::{CpuCounters, MemoryEvents, Pressure};
use std::path::{Path, PathBuf};

#[derive(Debug, thiserror::Error)]
pub enum CgroupError {
    #[error("cannot read {path}: {source}")]
    Io {
        path: PathBuf,
        #[source]
        source: std::io::Error,
    },
    #[error("process {0} has no cgroup v2 entry (is this a cgroup v1 host?)")]
    NoV2Entry(i64),
}

/// Everything we managed to read for one cgroup. Missing files become `None`
/// (for example PSI files when the kernel was built without `CONFIG_PSI`).
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Reading {
    pub cpu: Option<CpuCounters>,
    pub mem_current: Option<u64>,
    pub mem_events: Option<MemoryEvents>,
    pub pressure: Option<Pressure>,
}

#[derive(Debug, Clone)]
pub struct CgroupFs {
    sys: PathBuf,
    proc_root: PathBuf,
}

impl CgroupFs {
    /// The real host paths.
    pub fn host() -> Self {
        Self::with_roots("/sys/fs/cgroup", "/proc")
    }

    pub fn with_roots(sys: impl Into<PathBuf>, proc_root: impl Into<PathBuf>) -> Self {
        Self { sys: sys.into(), proc_root: proc_root.into() }
    }

    /// A pure cgroup v2 ("unified") host has `cgroup.controllers` at the root.
    pub fn is_v2(&self) -> bool {
        self.sys.join("cgroup.controllers").is_file()
    }

    /// Resolve the cgroup directory of a process via the `0::<path>` line.
    pub fn dir_for_pid(&self, pid: i64) -> Result<PathBuf, CgroupError> {
        let file = self.proc_root.join(pid.to_string()).join("cgroup");
        let text = read(&file)?;
        let relative_path =
            text.lines().find_map(|line| line.strip_prefix("0::")).ok_or(CgroupError::NoV2Entry(pid))?;
        Ok(self.sys.join(relative_path.trim().trim_start_matches('/')))
    }

    /// Read whatever is available in a cgroup directory.
    pub fn read(&self, dir: &Path) -> Reading {
        let read_file = |name: &str| std::fs::read_to_string(dir.join(name)).ok();
        Reading {
            cpu: read_file("cpu.stat").map(|file_content| parse_cpu_stat(&file_content)),
            mem_current: read_file("memory.current")
                .and_then(|file_content| file_content.trim().parse().ok()),
            mem_events: read_file("memory.events").map(|file_content| parse_memory_events(&file_content)),
            pressure: {
                let pressure = Pressure {
                    cpu: read_file("cpu.pressure")
                        .and_then(|file_content| parse_pressure_some_avg10(&file_content)),
                    memory: read_file("memory.pressure")
                        .and_then(|file_content| parse_pressure_some_avg10(&file_content)),
                    io: read_file("io.pressure")
                        .and_then(|file_content| parse_pressure_some_avg10(&file_content)),
                };
                (pressure != Pressure::default()).then_some(pressure)
            },
        }
    }
}

fn read(path: &Path) -> Result<String, CgroupError> {
    std::fs::read_to_string(path).map_err(|source| CgroupError::Io { path: path.to_owned(), source })
}

/// Iterate `key value` lines (the kernel's "flat keyed" format), skipping junk.
fn flat_keyed(text: &str) -> impl Iterator<Item = (&str, u64)> {
    text.lines().filter_map(|line| {
        let (key, value) = line.split_once(' ')?;
        Some((key, value.trim().parse().ok()?))
    })
}

/// `cpu.stat` reports microseconds; we store nanoseconds to match the Docker API.
pub fn parse_cpu_stat(text: &str) -> CpuCounters {
    let mut counters = CpuCounters::default();
    for (key, value) in flat_keyed(text) {
        match key {
            "usage_usec" => counters.usage_ns = value.saturating_mul(1000),
            "nr_periods" => counters.periods = value,
            "nr_throttled" => counters.throttled_periods = value,
            "throttled_usec" => counters.total_throttled_ns = value.saturating_mul(1000),
            _ => {}
        }
    }
    counters
}

pub fn parse_memory_events(text: &str) -> MemoryEvents {
    let mut events = MemoryEvents::default();
    for (key, value) in flat_keyed(text) {
        match key {
            "low" => events.low = value,
            "high" => events.high = value,
            "max" => events.max = value,
            "oom" => events.oom = value,
            "oom_kill" => events.oom_kill = value,
            _ => {}
        }
    }
    events
}

/// Parse the `avg10` value of the `some` line, e.g.
/// `some avg10=1.23 avg60=0.50 avg300=0.10 total=12345`.
pub fn parse_pressure_some_avg10(text: &str) -> Option<f64> {
    let some_line = text.lines().find(|line| line.starts_with("some "))?;
    some_line
        .split_whitespace()
        .find_map(|field| field.strip_prefix("avg10="))
        .and_then(|value| value.parse().ok())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    #[test]
    fn parses_cpu_stat() {
        let counters = parse_cpu_stat(
            "usage_usec 2000\nuser_usec 1500\nsystem_usec 500\nnr_periods 100\nnr_throttled 25\nthrottled_usec 4000\n",
        );
        assert_eq!(
            counters,
            CpuCounters {
                usage_ns: 2_000_000,
                periods: 100,
                throttled_periods: 25,
                total_throttled_ns: 4_000_000
            }
        );
    }

    #[test]
    fn parses_memory_events_and_ignores_unknown_keys() {
        let events = parse_memory_events("low 0\nhigh 7\nmax 3\noom 1\noom_kill 1\noom_group_kill 0\n");
        assert_eq!(events, MemoryEvents { low: 0, high: 7, max: 3, oom: 1, oom_kill: 1 });
    }

    #[test]
    fn parses_pressure() {
        let text = "some avg10=12.50 avg60=3.00 avg300=1.00 total=99\nfull avg10=2.00 avg60=1.00 avg300=0.00 total=10\n";
        assert_eq!(parse_pressure_some_avg10(text), Some(12.5));
        assert_eq!(parse_pressure_some_avg10("garbage"), None);
    }

    /// Build a fake /sys/fs/cgroup + /proc and resolve a rootless-Podman-style path.
    #[test]
    fn resolves_and_reads_a_container_cgroup() {
        let tmp_dir = tempfile::tempdir().unwrap();
        let sys = tmp_dir.path().join("sys");
        let proc_root = tmp_dir.path().join("proc");
        let relative_path =
            "user.slice/user-1000.slice/user@1000.service/user.slice/libpod-abc.scope/container";
        let dir = sys.join(relative_path);
        fs::create_dir_all(&dir).unwrap();
        fs::write(sys.join("cgroup.controllers"), "cpu memory io pids\n").unwrap();
        fs::write(dir.join("memory.current"), "1048576\n").unwrap();
        fs::write(dir.join("memory.events"), "low 0\nhigh 0\nmax 2\noom 1\noom_kill 1\n").unwrap();
        fs::write(dir.join("memory.pressure"), "some avg10=4.00 avg60=0 avg300=0 total=1\n").unwrap();
        fs::create_dir_all(proc_root.join("42")).unwrap();
        fs::write(proc_root.join("42/cgroup"), format!("0::/{relative_path}\n")).unwrap();

        let cgroups = CgroupFs::with_roots(&sys, &proc_root);
        assert!(cgroups.is_v2());
        let found = cgroups.dir_for_pid(42).unwrap();
        assert_eq!(found, dir);

        let reading = cgroups.read(&found);
        assert_eq!(reading.mem_current, Some(1_048_576));
        assert_eq!(reading.mem_events.unwrap().oom_kill, 1);
        assert_eq!(reading.pressure.unwrap().memory, Some(4.0));
        assert_eq!(reading.cpu, None, "cpu.stat was not written, so it must be None");
    }

    #[test]
    fn v1_host_has_no_unified_entry() {
        let tmp_dir = tempfile::tempdir().unwrap();
        fs::create_dir_all(tmp_dir.path().join("proc/7")).unwrap();
        fs::write(tmp_dir.path().join("proc/7/cgroup"), "4:memory:/docker/abc\n").unwrap();
        let cgroups = CgroupFs::with_roots(tmp_dir.path().join("sys"), tmp_dir.path().join("proc"));
        assert!(!cgroups.is_v2());
        assert!(matches!(cgroups.dir_for_pid(7), Err(CgroupError::NoV2Entry(7))));
    }
}
