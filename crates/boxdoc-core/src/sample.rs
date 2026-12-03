//! The data model. Every field is optional because what we can see depends on
//! the environment: the engine API always gives CPU and memory, while
//! `memory.events` and PSI need local cgroup v2 access.

use serde::{Deserialize, Serialize};
use std::collections::VecDeque;

/// Cumulative CPU counters. Rules work on the difference between two samples.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct CpuCounters {
    /// Total CPU time used, in nanoseconds.
    pub usage_ns: u64,
    /// Number of CFS enforcement periods that have elapsed.
    pub periods: u64,
    /// Periods in which the container hit its quota and was paused.
    pub throttled_periods: u64,
    /// Total time spent throttled, in nanoseconds.
    pub total_throttled_ns: u64,
}

/// Cumulative counters from cgroup v2 `memory.events`.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct MemoryEvents {
    pub low: u64,
    /// Times usage went over `memory.high` and was throttled/reclaimed.
    pub high: u64,
    /// Times usage was about to go over `memory.max`.
    pub max: u64,
    /// Times the cgroup hit its limit and the OOM killer was invoked.
    pub oom: u64,
    /// Processes killed by the OOM killer in this cgroup.
    pub oom_kill: u64,
}

/// Pressure stall information: the "some" avg10 figure for each resource,
/// i.e. the % of the last 10 s in which at least one task was stalled.
#[derive(Debug, Clone, Copy, Default, PartialEq, Serialize, Deserialize)]
pub struct Pressure {
    pub cpu: Option<f64>,
    pub memory: Option<f64>,
    pub io: Option<f64>,
}

/// One measurement of one container.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct Sample {
    /// Unix time in milliseconds.
    pub unix_ts_ms: u64,
    pub cpu: Option<CpuCounters>,
    /// Memory in use, in bytes.
    pub mem_bytes: Option<u64>,
    pub mem_events: Option<MemoryEvents>,
    pub pressure: Option<Pressure>,
}

/// Configured limits, from `docker inspect`.
#[derive(Debug, Clone, Copy, Default, PartialEq, Serialize, Deserialize, schemars::JsonSchema)]
pub struct Limits {
    /// Memory limit in bytes; `None` means unlimited.
    pub memory_bytes: Option<u64>,
    /// CPU limit in cores (e.g. 0.5); `None` means unlimited.
    pub cpus: Option<f64>,
}

/// How much detail we could collect for a container.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum Mode {
    /// Engine API only (remote host, Docker Desktop, cgroup v1, no permission).
    Api,
    /// Engine API plus local cgroup v2 files.    
    Cgroup,
}

/// A bounded history of samples. Oldest samples fall off the front.
#[derive(Debug, Clone)]
pub struct Window {
    samples: VecDeque<Sample>,
    capacity: usize,
}

impl Window {
    pub fn new(capacity: usize) -> Self {
        assert!(capacity >= 2, "a window needs at least two samples to compute rates");
        Self { samples: VecDeque::with_capacity(capacity), capacity }
    }

    pub fn push(&mut self, sample: Sample) {
        if self.samples.len() == self.capacity {
            self.samples.pop_front();
        }
        self.samples.push_back(sample);
    }

    pub fn first(&self) -> Option<&Sample> {
        self.samples.front()
    }

    pub fn last(&self) -> Option<&Sample> {
        self.samples.back()
    }

    pub fn len(&self) -> usize {
        self.samples.len()
    }

    pub fn is_empty(&self) -> bool {
        self.samples.is_empty()
    }

    pub fn iter(&self) -> impl Iterator<Item = &Sample> {
        self.samples.iter()
    }

    pub fn to_vec(&self) -> Vec<Sample> {
        self.samples.iter().cloned().collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn window_drops_oldest_when_full() {
        let mut w = Window::new(2);
        for unix_ts_ms in 1..=3 {
            w.push(Sample { unix_ts_ms, ..Default::default() });
        }
        assert_eq!(w.len(), 2);
        assert_eq!(w.first().unwrap().unix_ts_ms, 2);
        assert_eq!(w.last().unwrap().unix_ts_ms, 3);
    }
}
