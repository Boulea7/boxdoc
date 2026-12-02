# Architecture

```text
 Docker / Podman API (bollard)           /sys/fs/cgroup/<container>/   (local cgroup v2 only)
 list · inspect · stats · events · logs  cpu.stat · memory.events · *.pressure
              │                                    │
              └──────────────┬─────────────────────┘
                             ▼
                engine.rs ──► Sample (per container, every --interval)
                             │
                monitor.rs: Window of 30 samples per container
                             │
          ┌──────────────────┼────────────────────────┐
          ▼                  ▼                        ▼
   tui/ (Doctor tab)    check.rs (text/JSON)    record.rs: on `die`, save
          ▲                                     Crash → SQLite (store.rs)
          └──────────── Crashes tab reads ◄───────────┘
```

## Crates

- **`boxdoc-core`** (library) has no UI and no engine client, so all of it is unit-tested without Docker.
  - `sample.rs`: the data model (`Sample`, `Limits`, `Window`).
  - `cgroup.rs`: cgroup v2 file parsers, and finding a container's cgroup from its PID.
  - `rules.rs`: diagnosis rules. Each rule is a pure function `&Context -> Option<Finding>`.
  - `exit.rs`: classifies a death from its exit code, `OOMKilled` and the preceding events.
  - `store.rs`: SQLite crash storage (WAL mode, schema version in `user_version`).
  - `report.rs`: Markdown post-mortems.
- **`boxdoc`** (binary) contains the engine client, the sampling loop, the CLI, the recorder and the TUI.

## Key decisions

- **cgroup path from `/proc/<pid>/cgroup`, not a guessed path.** Docker's systemd driver, Docker's cgroupfs driver, rootful Podman and rootless Podman all use different layouts. Resolving from the PID covers all of them with one code path.

- **Rate rules use the first and last sample of a window.** cgroup counters are cumulative, so totals since container start would hide what is happening now.

- **The recorder is a separate process from the TUI.** Crashes happen when nobody is looking, and both processes share one SQLite file. WAL mode lets the TUI read while the recorder writes.

- **The TUI samples on a tokio task and draws on the main thread.** They talk over a channel, so slow engine calls never freeze key handling.

- **Elm-style TUI.** Keys become `Action`s, `App::apply` changes state, and `ui::render` draws without side effects. That's why `App` and every screen can be tested on their own (insta snapshots).

## Adding a diagnosis rule

1. Write a function in `crates/boxdoc-core/src/rules.rs` and add it to `RULES`.
2. Give it a stable kebab-case id. Rule ids are part of the JSON output.
3. Add a unit test that builds a `Window` by hand.
4. Document the rule in the README.
