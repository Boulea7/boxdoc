<div align="center">

# 📦 boxdoc

**Why is my container slow, and why did it die?**

![boxdoc: containers ranked by health, a CPU-throttled container explained, and a recorded OOM crash](https://raw.githubusercontent.com/Jesse-11/boxdoc/main/docs/demo.gif)

[![crates.io](https://img.shields.io/crates/v/boxdoc)](https://crates.io/crates/boxdoc)
[![CI](https://github.com/Jesse-11/boxdoc/actions/workflows/ci.yml/badge.svg)](https://github.com/Jesse-11/boxdoc/actions/workflows/ci.yml)
[![docs.rs](https://img.shields.io/docsrs/boxdoc-core?label=docs.rs)](https://docs.rs/boxdoc-core)
[![License: MIT OR Apache-2.0](https://img.shields.io/crates/l/boxdoc)](https://github.com/Jesse-11/boxdoc#license)
[![Built With Ratatui](https://img.shields.io/badge/Built_With_Ratatui-000?logo=ratatui&logoColor=fff)](https://ratatui.rs/)

</div>

A terminal tool for Docker and Podman with two jobs:

- **Doctor:** it ranks your running containers by health and explains problems in plain English, with the numbers behind each verdict and a suggested fix. It detects CPU throttling (including the "bursty" case where the average looks fine), memory close to its limit, processes OOM-killed inside a container that kept running, memory and I/O pressure, failing healthchecks and missing limits.

- **Black box:** a small recorder (`boxdoc record`) watches for container deaths. For each one it saves the exit reason, the last minute of samples and the final log lines, so you can see what happened while nobody was watching.

boxdoc is **read-only**: it never starts, stops or changes containers.

## Install

```sh
cargo install --git https://github.com/Jesse-11/boxdoc --locked
cargo install boxdoc --locked
```

Prebuilt binaries for Linux, macOS and Windows are on the [releases page](https://github.com/Jesse-11/boxdoc/releases), along with a shell installer.

## Use

```sh
boxdoc                 # open the TUI
boxdoc check           # diagnose once and exit
boxdoc check --json    # the same, for scripts
boxdoc record          # run the crash recorder
boxdoc crashes         # list recorded crashes
boxdoc report 12       # Markdown post-mortem of crash #12, ready to paste into an issue
```

boxdoc connects the way the `docker` CLI does: `DOCKER_HOST`, then your current docker context, then the default socket. Add `--podman` to auto-detect a rootful or rootless Podman socket.

Crash times use the system's local time zone, or UTC if the system zone cannot be determined. The plain text from `boxdoc crashes` and the Markdown from `boxdoc report` include the UTC offset. Recorder log lines use UTC.

### Keys

| Key | Action |
| --- | --- |
| `↑` `↓` or `j` `k` | Move |
| `g` / `G` | First / last |
| `Tab`, `1`, `2` | Doctor / Crashes tab |
| `?` | Help |
| `q`, `Esc`, `Ctrl-C` | Quit |

### `boxdoc check` exit status

| Code | Meaning |
| --- | --- |
| 0 | No warnings (INFO findings allowed) |
| 1 | At least one warning |
| 2 | At least one critical finding |
| 3 | boxdoc could not run (for example, no access to the engine) |

The JSON output has a `schema_version`. Rule ids (`cpu-throttle`, `memory-near-limit`, `oom-kill-inside`, `restart-loop`, `memory-pressure`, `io-pressure`, `no-memory-limit`, `healthcheck-failing`) are stable.

### Diagnosis thresholds

BoxDoc reads an optional `config.toml` from its platform config directory
(`~/.config/boxdoc/config.toml` on Linux by default). Run `boxdoc paths` to see
the path. Set `BOXDOC_CONFIG` or pass `--config <path>` to select another file.
The flag takes precedence over the environment variable.

The TUI, `check` and `record` use the defaults below if the file is absent.
Set just the thresholds you want to override:

```toml
[thresholds]
throttle_warn = 0.05
mem_warn = 0.85
```

| Key | Default | Unit |
| --- | --- | --- |
| `throttle_warn` | 0.10 | Fraction of CPU periods throttled |
| `throttle_crit` | 0.25 | Fraction of CPU periods throttled |
| `mem_warn` | 0.90 | Fraction of the container's memory limit |
| `mem_crit` | 0.97 | Fraction of the container's memory limit |
| `mem_pressure_warn` | 10.0 | Memory PSI `some avg10` percentage |
| `io_pressure_warn` | 25.0 | I/O PSI `some avg10` percentage |
| `restart_loop_deaths` | 3 | Number of deaths in 10 minutes |

Use fractions from 0 to 1 and PSI percentages from 0 to 100. Set each warning
threshold at or below its critical threshold, and set the death count to at
least 1. An invalid config stops diagnosis with exit code 3. Threshold changes
apply when BoxDoc starts. Existing crash reports keep their saved findings.

## Running the recorder as a service

The recorder follows logs while `--rm` containers run. A container removed before the recorder attaches can still leave a report without logs.

Crash history only exists if the recorder was running when the container died. Unit files are in [`contrib/systemd`](contrib/systemd):

- **`boxdoc-record.service`** is system-wide, for Docker. It runs as a throwaway user in the `docker` group, with systemd hardening and a 64 MB memory cap.
- **`boxdoc-record-user.service`** is per user, for rootless Podman or rootless Docker.

Data lives in your platform's data directory (`~/.local/share/boxdoc` on Linux). Run `boxdoc paths` to see where.

## What it can see

| Where boxdoc runs | Mode | What you get |
| --- | --- | --- |
| Linux host, cgroup v2, local engine | `cgroup v2` | Everything: throttling, memory, OOM-kill counts, pressure (PSI) |
| cgroup v1 host, remote `DOCKER_HOST`, Docker Desktop (macOS/Windows) | `API only` | Throttling, memory, limits, exit reasons; no OOM-kill counts or PSI |

The current mode is shown in the header.

## Privacy and security

- boxdoc makes no network calls except to your container engine, and has no telemetry.

- Access to the Docker socket is root-equivalent. Because boxdoc only reads, you can point `DOCKER_HOST` at a read-only socket proxy instead.

- Captured log lines can contain secrets, so the crash database is created readable only by you (mode 0600). Use `boxdoc record --no-logs` to skip log capture entirely.

- `NO_COLOR` is respected. Severity is always shown as text (CRIT/WARN/INFO/OK) as well as colour.

## Known limitations

- **When boxdoc runs inside a container:** it needs `--pid=host` and `/sys/fs/cgroup` mounted read-only to reach cgroup v2 mode. Otherwise it falls back to API-only mode.

## Contributing

Contributions are welcome. Start with [CONTRIBUTING.md](CONTRIBUTING.md); issues labelled `good first issue` are a good place to begin. [ARCHITECTURE.md](ARCHITECTURE.md) explains how the code fits together.

## License

Licensed under either of [Apache License, Version 2.0](LICENSE-APACHE) or [MIT license](LICENSE-MIT), at your option.

Unless you explicitly state otherwise, any contribution you intentionally submit for inclusion in this work, as defined in the Apache-2.0 license, shall be dual licensed as above, without any additional terms or conditions.
