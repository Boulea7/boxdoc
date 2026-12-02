# boxdoc

**Why is my container slow, and why did it die?**

boxdoc is a terminal tool for Docker and Podman. It ranks your running containers by health and explains problems in plain English, with the numbers behind each verdict and a suggested fix: CPU throttling (including the "bursty" case where the average looks fine), memory close to its limit, processes OOM-killed inside a container that kept running, memory and I/O pressure, failing healthchecks and missing limits.

> 🚧 Early development: the crash recorder is coming next.

## Install

```sh
cargo install --git https://github.com/Jesse-11/boxdoc --locked
```

## Use

```sh
boxdoc                 # open the TUI
boxdoc check           # diagnose all running containers once
boxdoc check --json    # the same, for scripts
```

boxdoc connects the way the `docker` CLI does: `DOCKER_HOST`, then your current docker context, then the default socket. Add `--podman` to auto-detect a rootful or rootless Podman socket.

### Keys

| Key | Action |
|---|---|
| `↑` `↓` or `j` `k` | Move |
| `g` / `G` | First / last |
| `Tab`, `1`, `2` | Doctor / Crashes tab |
| `?` | Help |
| `q`, `Esc`, `Ctrl-C` | Quit |

`NO_COLOR` is respected. Severity is always shown as text (CRIT/WARN/INFO/OK) as well as colour.



### `boxdoc check` exit status

| Code | Meaning |
|---|---|
| 0 | No warnings (INFO findings allowed) |
| 1 | At least one warning |
| 2 | At least one critical finding |
| 3 | boxdoc could not run (for example, no access to the engine) |

The JSON output has a `schema_version`. Rule ids (`cpu-throttle`, `memory-near-limit`, `oom-kill-inside`, `restart-loop`, `memory-pressure`, `io-pressure`, `no-memory-limit`, `healthcheck-failing`) are stable.

## What it can see

| Where boxdoc runs | Mode | What you get |
|---|---|---|
| Linux host, cgroup v2, local engine | `cgroup v2` | Everything: throttling, memory, OOM-kill counts, pressure (PSI) |
| cgroup v1 host, remote `DOCKER_HOST`, Docker Desktop (macOS/Windows) | `API only` | Throttling, memory, limits; no OOM-kill counts or PSI |
 
## License

Licensed under either of [Apache License, Version 2.0](LICENSE-APACHE) or [MIT license](LICENSE-MIT), at your option.

Unless you explicitly state otherwise, any contribution you intentionally submit for inclusion in this work, as defined in the Apache-2.0 license, shall be dual licensed as above, without any additional terms or conditions.
