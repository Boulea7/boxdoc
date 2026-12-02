//! End-to-end tests against a real Docker engine.
//!
//! Ignored by default because they need Docker and the test image:
//!
//! ```sh
//! scripts/build-test-image.sh
//! cargo test -p boxdoc --test docker -- --ignored --test-threads=1
//! ```

use serde_json::Value;
use std::path::Path;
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

impl Recorder {
    fn start(data_dir: &Path) -> Self {
        let child = Command::new(BIN)
            .args(["record", "--interval", "0.5"])
            .env("BOXDOC_DATA_DIR", data_dir)
            .stderr(Stdio::null())
            .spawn()
            .unwrap();
        sleep(Duration::from_secs(2)); // let it subscribe to events
        Self(child)
    }
}

impl Drop for Recorder {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

fn boxdoc_json(data_dir: &Path, args: &[&str]) -> Value {
    let out = Command::new(BIN).args(args).env("BOXDOC_DATA_DIR", data_dir).output().unwrap();
    serde_json::from_slice(&out.stdout)
        .unwrap_or_else(|e| panic!("bad JSON ({e}): {}", String::from_utf8_lossy(&out.stderr)))
}

fn wait_for_crashes(data_dir: &Path, names: &[&str]) -> Value {
    let deadline = Instant::now() + Duration::from_secs(30);
    loop {
        let list = boxdoc_json(data_dir, &["crashes", "--json"]);
        let crashes = list.as_array().unwrap();
        if names.iter().all(|name| crashes.iter().any(|crash| crash["name"] == *name)) {
            return list;
        }
        assert!(Instant::now() < deadline, "crashes not recorded in time: {list}");
        sleep(Duration::from_millis(500));
    }
}

fn report(data_dir: &Path, crash: &Value) -> String {
    let id = crash["id"].as_i64().unwrap().to_string();
    let out = Command::new(BIN).args(["report", &id]).env("BOXDOC_DATA_DIR", data_dir).output().unwrap();
    assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
    String::from_utf8(out.stdout).unwrap()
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
    let _recorder = Recorder::start(tmp.path());

    let _oom = Container::run("bxt-oom", &["--memory", "32m", IMAGE, "mem", "100", "30"]);
    let _err = Container::run("bxt-err", &[IMAGE, "exit", "3", "1000"]);

    let crashes = wait_for_crashes(tmp.path(), &["bxt-oom", "bxt-err"]);
    let by_name = |n: &str| crashes.as_array().unwrap().iter().find(|c| c["name"] == n).unwrap();
    assert_eq!(by_name("bxt-oom")["reason"]["kind"], "oom_limit");
    assert_eq!(by_name("bxt-err")["reason"], serde_json::json!({"kind": "app_error", "code": 3}));

    // The report includes the log tail captured at death.
    let md = report(tmp.path(), by_name("bxt-err"));
    assert!(md.contains("fatal: simulated failure"), "{md}");
}

#[test]
#[ignore = "needs Docker and scripts/build-test-image.sh"]
fn recorder_keeps_the_final_log_line_for_an_auto_removed_container() {
    let tmp = tempfile::tempdir().unwrap();
    let _recorder = Recorder::start(tmp.path());
    let name = format!("bxt-auto-remove-{}", std::process::id());
    let _container = Container::run(&name, &["--rm", IMAGE, "exit", "3", "1500"]);
    let crashes = wait_for_crashes(tmp.path(), &[&name]);
    let crash = crashes.as_array().unwrap().iter().find(|crash| crash["name"] == name).unwrap();
    assert_eq!(crash["reason"], serde_json::json!({"kind": "app_error", "code": 3}));
    let md = report(tmp.path(), crash);
    assert!(md.contains("fatal: simulated failure"), "{md}");
}
