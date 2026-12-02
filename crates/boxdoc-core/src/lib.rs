//! Core logic for boxdoc: no UI and no container-engine client, so everything
//! here can be unit-tested without Docker.
//!
//! - [`sample`]: the data model (one point-in-time measurement of a container).
//! - [`cgroup`]: reads cgroup v2 files (`memory.events`, PSI, `cpu.stat`).
//! - [`rules`]: turns a window of samples into plain-English findings.

pub mod cgroup;
pub mod rules;
pub mod sample;
