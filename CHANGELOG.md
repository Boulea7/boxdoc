# Changelog

All notable changes to this project are documented here. The format is based on [Keep a Changelog](https://keepachangelog.com/en/1.1.0/), and this project follows [Semantic Versioning](https://semver.org/spec/v2.0.0.html). The CLI, the `--json` output (`schema_version`) and the crash database are the public interface.

## [Unreleased]

## [0.1.0] - 2026-12-02

First release.

### Added

- `boxdoc`: TUI ranking containers by health, with plain-English findings (CPU throttling incl. bursty, memory near limit, OOM kills inside running containers, memory/IO pressure, failing healthchecks, missing limits).

- `boxdoc check [--json]`: one-shot diagnosis with exit codes 0/1/2/3 for scripts and CI.

- `boxdoc record`: crash recorder saving exit reason, the last minute of samples and the log tail; `boxdoc crashes` and `boxdoc report <id>`.

- systemd units for running the recorder as a service.