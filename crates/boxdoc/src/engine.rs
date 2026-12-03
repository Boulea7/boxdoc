//! Talking to Docker or Podman (via its Docker-compatible API) with bollard,
//! and enriching samples with cgroup v2 files when we're on the same host.

use bollard::Docker;
use bollard::models::{ContainerInspectResponse, ContainerStatsResponse, HostConfig};
use bollard::query_parameters::{InspectContainerOptions, ListContainersOptions, LogsOptions, StatsOptions};
use boxdoc_core::cgroup::CgroupFs;
use boxdoc_core::sample::{CpuCounters, Limits, Mode, Sample};
use color_eyre::eyre::{Result, WrapErr, eyre};
use futures_util::StreamExt;
use serde::Serialize;

#[cfg(unix)]
const DEFAULT_HOST: &str = "unix:///var/run/docker.sock";
#[cfg(windows)]
const DEFAULT_HOST: &str = "npipe:////./pipe/docker_engine";

/// Static-ish facts about a container, from list + inspect.
#[derive(Debug, Clone, Default, PartialEq, Serialize, schemars::JsonSchema)]
pub struct Facts {
    pub id: String,
    pub name: String,
    pub image: String,
    /// `running`, `exited`, `restarting`, ...
    pub status: String,
    pub running: bool,
    #[serde(skip)]
    pub pid: Option<i64>,
    #[serde(skip)]
    pub auto_remove: bool,
    pub limits: Limits,
    pub exit_code: Option<i64>,
    pub oom_killed: bool,
    pub restart_count: i64,
    /// `healthy`, `unhealthy`, `starting`, or `None` without a healthcheck.
    pub health: Option<String>,
}

pub struct Engine {
    pub docker: Docker,
    /// Where we connected, for display and error messages.
    pub host: String,
    /// Present only when the engine is local and the host uses cgroup v2.
    cgroup: Option<CgroupFs>,
}

impl Engine {
    /// Connect the way the Docker CLI does (DOCKER_HOST, then the current
    /// context, then the default socket), or discover a Podman socket.
    pub async fn connect(podman: bool) -> Result<Self> {
        let (docker, host) = if podman {
            #[cfg(unix)]
            {
                (Docker::connect_with_podman_defaults()?, "podman (auto-detected socket)".to_string())
            }
            #[cfg(not(unix))]
            return Err(eyre!("--podman is only supported on Linux and macOS"));
        } else {
            let host = bollard::context::resolve_host(DEFAULT_HOST)?;
            (Docker::connect_with_host(&host)?, host)
        };
        docker.ping().await.map_err(|error| eyre!(connection_hint(&host, &error)))?;
        // Use the newest API version both sides understand.
        let docker = docker.negotiate_version().await?;

        let local = podman || host.starts_with("unix://");
        let fs = CgroupFs::host();
        let cgroup = (local && fs.is_v2()).then_some(fs);
        Ok(Self { docker, host, cgroup })
    }

    pub fn mode(&self) -> Mode {
        if self.cgroup.is_some() { Mode::Cgroup } else { Mode::Api }
    }

    /// List containers and inspect each one. Containers that vanish between
    /// the list and the inspect are skipped.
    pub async fn containers(&self, all: bool) -> Result<Vec<Facts>> {
        let list = self
            .docker
            .list_containers(Some(ListContainersOptions { all, ..Default::default() }))
            .await
            .wrap_err("listing containers")?;
        let inspects = futures_util::future::join_all(
            list.iter().filter_map(|container| container.id.as_deref()).map(|id| self.inspect(id)),
        )
        .await;
        Ok(inspects.into_iter().filter_map(Result::ok).collect())
    }

    pub async fn inspect(&self, id: &str) -> Result<Facts> {
        let result = self.docker.inspect_container(id, None::<InspectContainerOptions>).await?;
        Ok(facts_from_inspect(&result))
    }

    /// One measurement. CPU and memory come from the stats API; on a local
    /// cgroup v2 host we add `memory.events` and PSI, and prefer the kernel's
    /// own `cpu.stat`.
    pub async fn sample(&self, facts: &Facts) -> Result<Sample> {
        let options = StatsOptions { stream: false, one_shot: true };
        let stats = self
            .docker
            .stats(&facts.id, Some(options))
            .next()
            .await
            .ok_or_else(|| eyre!("no stats returned for {}", facts.name))??;
        let mut sample = sample_from_stats(&stats, now_unix_ms());

        if let (Some(fs), Some(pid)) = (&self.cgroup, facts.pid.filter(|pid| *pid > 0))
            && let Ok(dir) = fs.dir_for_pid(pid)
        {
            let reading = fs.read(&dir);
            sample.cpu = reading.cpu.or(sample.cpu);
            sample.mem_events = reading.mem_events;
            sample.pressure = reading.pressure;
        }
        Ok(sample)
    }

    /// The last `lines` lines of stdout and stderr. Returns an empty list if.
    /// the container (and its logs) are already gone, e.g. after `--rm`.
    pub async fn log_tail(&self, id: &str, lines: usize) -> Vec<String> {
        let opts = LogsOptions { stdout: true, stderr: true, tail: lines.to_string(), ..Default::default() };
        let chunks: Vec<_> = self.docker.logs(id, Some(opts)).collect().await;
        let text: String = chunks.into_iter().filter_map(Result::ok).map(|c| c.to_string()).collect();
        text.lines().map(str::to_owned).collect()
    }
}

/// Turn the most common connection failures into an actionable message.
fn connection_hint(host: &str, err: &bollard::errors::Error) -> String {
    let raw = err.to_string();
    let hint = if raw.contains("Permission denied") || raw.contains("permission denied") {
        "Your user can't access the socket. Add yourself to the `docker` group (then log out and in), \
         or point DOCKER_HOST at a read-only socket proxy."
    } else if raw.contains("No such file") || raw.contains("Connection refused") || raw.contains("os error 2")
    {
        "Is the engine running? Start Docker, or use --podman for Podman (systemctl --user start podman.socket)."
    } else {
        "Check DOCKER_HOST and `docker context ls`."
    };
    format!("cannot connect to {host}: {raw}\nhint: {hint}")
}

pub fn now_unix_ms() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |duration_since_epoch| duration_since_epoch.as_millis() as u64)
}

pub fn facts_from_inspect(response: &ContainerInspectResponse) -> Facts {
    let state = response.state.as_ref();
    let name = response.name.as_deref().unwrap_or_default().trim_start_matches('/').to_string();
    Facts {
        id: response.id.clone().unwrap_or_default(),
        name,
        image: response.config.as_ref().and_then(|config| config.image.clone()).unwrap_or_default(),
        status: state.and_then(|state| state.status).map(|status| status.to_string()).unwrap_or_default(),
        running: state.and_then(|state| state.running).unwrap_or(false),
        pid: state.and_then(|state| state.pid),
        auto_remove: response.host_config.as_ref().and_then(|config| config.auto_remove).unwrap_or(false),
        limits: response.host_config.as_ref().map(limits_from_host_config).unwrap_or_default(),
        exit_code: state.and_then(|state| state.exit_code),
        oom_killed: state.and_then(|state| state.oom_killed).unwrap_or(false),
        restart_count: response.restart_count.unwrap_or(0),
        health: state
            .and_then(|state| state.health.as_ref())
            .and_then(|health| health.status.as_ref())
            .map(|status| status.to_string())
            .filter(|status| !status.is_empty() && status != "none"),
    }
}

/// `--memory` is in bytes (0 = unlimited). `--cpus` is stored as `NanoCpus`;
/// the older `--cpu-quota`/`--cpu-period` pair means the same thing.
pub fn limits_from_host_config(host_config: &HostConfig) -> Limits {
    let memory_bytes = host_config.memory.filter(|mem| *mem > 0).map(|mem| mem as u64);
    let cpus = match (host_config.nano_cpus, host_config.cpu_quota, host_config.cpu_period) {
        (Some(nano_cpus), _, _) if nano_cpus > 0 => Some(nano_cpus as f64 / 1e9),
        (_, Some(cpu_quota), cpu_period) if cpu_quota > 0 => {
            Some(cpu_quota as f64 / cpu_period.filter(|period| *period > 0).unwrap_or(100_000) as f64)
        }
        _ => None,
    };
    Limits { memory_bytes, cpus }
}

/// Map the stats API response onto our model. Memory follows `docker stats`:
/// usage minus inactive page cache (`inactive_file` on cgroup v2,
/// `total_inactive_file` on v1), which is what the kernel can't easily reclaim.
pub fn sample_from_stats(stats: &ContainerStatsResponse, unix_ts_ms: u64) -> Sample {
    let cpu = stats.cpu_stats.as_ref().and_then(|cpu_stats| {
        let usage_ns = cpu_stats.cpu_usage.as_ref()?.total_usage?;
        let throttling = cpu_stats.throttling_data.as_ref();
        Some(CpuCounters {
            usage_ns,
            periods: throttling.and_then(|throttling_data| throttling_data.periods).unwrap_or(0),
            throttled_periods: throttling
                .and_then(|throttling_data| throttling_data.throttled_periods)
                .unwrap_or(0),
            total_throttled_ns: throttling
                .and_then(|throttling_data| throttling_data.throttled_time)
                .unwrap_or(0),
        })
    });
    let mem_bytes = stats.memory_stats.as_ref().and_then(|memory_stats| {
        let usage = memory_stats.usage?;
        let cache = memory_stats
            .stats
            .as_ref()
            .and_then(|raw_stats| {
                raw_stats.get("inactive_file").or_else(|| raw_stats.get("total_inactive_file")).copied()
            })
            .unwrap_or(0);
        Some(usage.saturating_sub(cache))
    });
    Sample { unix_ts_ms, cpu, mem_bytes, ..Default::default() }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn maps_stats_like_docker_stats_does() {
        let json = r#"{
            "cpu_stats": {"cpu_usage": {"total_usage": 5000}, "online_cpus": 4,
                          "throttling_data": {"periods": 10, "throttled_periods": 3, "throttled_time": 900}},
            "memory_stats": {"usage": 1000, "limit": 4000, "stats": {"inactive_file": 200}}
        }"#;
        let stats: ContainerStatsResponse = serde_json::from_str(json).unwrap();
        let sample = sample_from_stats(&stats, 42);
        assert_eq!(sample.mem_bytes, Some(800));
        assert_eq!(
            sample.cpu,
            Some(CpuCounters { usage_ns: 5000, periods: 10, throttled_periods: 3, total_throttled_ns: 900 })
        );
    }

    #[test]
    fn reads_limits_from_either_cpu_setting() {
        let host_config = HostConfig { memory: Some(0), nano_cpus: Some(500_000_000), ..Default::default() };
        assert_eq!(limits_from_host_config(&host_config), Limits { memory_bytes: None, cpus: Some(0.5) });
        let host_config = HostConfig {
            memory: Some(1 << 20),
            cpu_quota: Some(150_000),
            cpu_period: Some(100_000),
            ..Default::default()
        };
        assert_eq!(
            limits_from_host_config(&host_config),
            Limits { memory_bytes: Some(1 << 20), cpus: Some(1.5) }
        );
    }
}
