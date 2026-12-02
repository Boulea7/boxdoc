//! End-to-end tests against a real Docker engine.
//!
//! Ignored by default because they need Docker and the test image:
//!
//! ```sh
//! scripts/build-test-image.sh
//! cargo test -p boxdoc --test docker -- --ignored --test-threads=1
//! ```

use serde_json::Value;
use std::process::{Child, Command, Stdio};
use std::thread::sleep;
use std::time::{Duration, Instant};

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

struct Recorder(Child);

impl Drop for Recorder {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

fn boxdoc_json(data_dir: &std::path::Path, args: &[&str]) -> Value {
    let out = Command::new(BIN).args(args).env("BOXDOC_DATA_DIR", data_dir).output().unwrap();
    serde_json::from_slice(&out.stdout)
        .unwrap_or_else(|e| panic!("bad JSON ({e}): {}", String::from_utf8_lossy(&out.stderr)))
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

#[test]
#[ignore = "needs Docker and scripts/build-test-image.sh"]
fn recorder_explains_an_oom_kill_and_an_app_error() {
    let tmp = tempfile::tempdir().unwrap();
    let rec = Command::new(BIN)
        .args(["record", "--interval", "0.5"])
        .env("BOXDOC_DATA_DIR", tmp.path())
        .stderr(Stdio::null())
        .spawn()
        .unwrap();
    let _rec = Recorder(rec);
    sleep(Duration::from_secs(2)); // let it subscribe to events

    let _oom = Container::run("bxt-oom", &["--memory", "32m", IMAGE, "mem", "100", "30"]);
    let _err = Container::run("bxt-err", &[IMAGE, "exit", "3", "1000"]);

    // Poll until both deaths are recorded.
    let deadline = Instant::now() + Duration::from_secs(30);
    let crashes = loop {
        let list = boxdoc_json(tmp.path(), &["crashes", "--json"]);
        let names: Vec<&str> = list.as_array().unwrap().iter().filter_map(|c| c["name"].as_str()).collect();
        if names.contains(&"bxt-oom") && names.contains(&"bxt-err") {
            break list;
        }
        assert!(Instant::now() < deadline, "crashes not recorded in time: {list}");
        sleep(Duration::from_millis(500));
    };
    let by_name = |n: &str| crashes.as_array().unwrap().iter().find(|c| c["name"] == n).unwrap().clone();
    assert_eq!(by_name("bxt-oom")["reason"]["kind"], "oom_limit");
    assert_eq!(by_name("bxt-err")["reason"], serde_json::json!({"kind": "app_error", "code": 3}));

    // The report includes the log tail captured at death.
    let id = by_name("bxt-err")["id"].as_i64().unwrap().to_string();
    let out = Command::new(BIN).args(["report", &id]).env("BOXDOC_DATA_DIR", tmp.path()).output().unwrap();
    let md = String::from_utf8(out.stdout).unwrap();
    assert!(md.contains("fatal: simulated failure"), "{md}");
}
