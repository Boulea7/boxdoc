//! End-to-end tests against a real Docker engine.
//!
//! Ignored by default because they need Docker and the test image:
//!
//! ```sh
//! scripts/build-test-image.sh
//! cargo test -p boxdoc --test docker -- --ignored --test-threads=1
//! ```

use serde_json::Value;
use std::process::{Command, Stdio};
use std::thread::sleep;
use std::time::Duration;

const IMAGE: &str = "boxdoc-stress:test";
const BIN: &str = env!("CARGO_BIN_EXE_boxdoc");

/// A container that is removed when the test ends, even if it fails.
struct Container(String);

impl Container {
    fn run(name: &str, args: &[&str]) -> Self {
        let _ = Command::new("docker").args(["rm", "-f", name]).output();
        let status = Command::new("docker")
            .args(["run", "-d", "--name", name])
            .args(args)
            .stdout(Stdio::null())
            .status()
            .expect("docker is installed");
        assert!(status.success(), "docker run {name} failed; did you run scripts/build-test-image.sh?");
        Self(name.to_string())
    }
}

impl Drop for Container {
    fn drop(&mut self) {
        let _ = Command::new("docker").args(["rm", "-f", &self.0]).output();
    }
}

#[test]
#[ignore = "needs Docker and scripts/build-test-image.sh"]
fn check_reports_cpu_throttling() {
    let tmp = tempfile::tempdir().unwrap();
    let _container = Container::run("bxt-throttled", &["--cpus", "0.2", IMAGE, "cpu", "2"]);
    sleep(Duration::from_secs(2));

    let out = Command::new(BIN)
        .args(["check", "--json", "--samples", "3"])
        .env("BOXDOC_DATA_DIR", tmp.path())
        .output()
        .unwrap();
    assert_eq!(out.status.code(), Some(2), "a critical finding must exit with status 2");
    let value: Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(value["schema_version"], 1);
    let container = value["containers"]
        .as_array()
        .unwrap()
        .iter()
        .find(|container_closure| container_closure["name"] == "bxt-throttled")
        .unwrap();
    assert_eq!(container["findings"][0]["rule"], "cpu-throttle");
    assert_eq!(container["findings"][0]["severity"], "crit");
}
