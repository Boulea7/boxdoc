//! Core logic for boxdoc: no UI and no container-engine client, so everything
//! here can be unit-tested without Docker.
//!
//! - [`sample`]: the data model (one point-in-time measurement of a container).
//! - [`cgroup`]: reads cgroup v2 files (`memory.events`, PSI, `cpu.stat`).
//! - [`rules`]: turns a window of samples into plain-English findings.
//! - [`exit`]: explains why a container stopped.
//! - [`store`]: SQLite storage for recorded crashes.
//! - [`report`]: Markdown post-mortems.

pub mod cgroup;
pub mod exit;
pub mod report;
pub mod rules;
pub mod sample;
pub mod store;

/// Version of the `--json` output and the database schema. Bump it, and note
/// the change in CHANGELOG.md, whenever either changes shape.
pub const SCHEMA_VERSION: u32 = 1;
