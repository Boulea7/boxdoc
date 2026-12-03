use boxdoc_core::rules::Thresholds;
use color_eyre::eyre::{Result, WrapErr, bail, ensure};
use serde::Deserialize;
use std::fs;
use std::io::ErrorKind;
use std::path::{Path, PathBuf};

#[derive(Deserialize)]
struct Config {
    #[serde(default)]
    thresholds: Thresholds,
}

pub fn path(explicit: Option<&Path>) -> Option<PathBuf> {
    explicit.map(Path::to_path_buf).or_else(|| {
        directories::ProjectDirs::from("", "", "boxdoc").map(|dirs| dirs.config_dir().join("config.toml"))
    })
}

pub fn load(explicit: Option<&Path>) -> Result<Thresholds> {
    let Some(path) = path(explicit) else {
        return Ok(Thresholds::default());
    };
    let text = match fs::read_to_string(&path) {
        Ok(text) => text,
        Err(error) if error.kind() == ErrorKind::NotFound => return Ok(Thresholds::default()),
        Err(error) => return Err(error).wrap_err_with(|| format!("reading config {}", path.display())),
    };
    parse(&text).wrap_err_with(|| format!("invalid config {}", path.display()))
}

fn parse(text: &str) -> Result<Thresholds> {
    let mut unknown = None;
    let config: Config = serde_ignored::deserialize(toml::de::Deserializer::parse(text)?, |key| {
        unknown.get_or_insert_with(|| key.to_string());
    })?;
    if let Some(key) = unknown {
        bail!("unknown config key `{key}`");
    }
    let thresholds = config.thresholds;
    for (key, value, max) in [
        ("throttle_warn", thresholds.throttle_warn, 1.0),
        ("throttle_crit", thresholds.throttle_crit, 1.0),
        ("mem_warn", thresholds.mem_warn, 1.0),
        ("mem_crit", thresholds.mem_crit, 1.0),
        ("mem_pressure_warn", thresholds.mem_pressure_warn, 100.0),
        ("io_pressure_warn", thresholds.io_pressure_warn, 100.0),
    ] {
        ensure!((0.0..=max).contains(&value), "thresholds.{key} must be between 0 and {max}");
    }
    ensure!(
        thresholds.throttle_warn <= thresholds.throttle_crit,
        "thresholds.throttle_warn must not exceed thresholds.throttle_crit"
    );
    ensure!(
        thresholds.mem_warn <= thresholds.mem_crit,
        "thresholds.mem_warn must not exceed thresholds.mem_crit"
    );
    ensure!(thresholds.restart_loop_deaths > 0, "thresholds.restart_loop_deaths must be at least 1");

    Ok(thresholds)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn missing_and_empty_files_use_defaults() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("config.toml");
        assert_eq!(load(Some(&path)).unwrap(), Thresholds::default());
        fs::write(&path, "# No settings\n").unwrap();
        assert_eq!(load(Some(&path)).unwrap(), Thresholds::default());
    }

    #[test]
    fn partial_file_overrides_only_supplied_keys() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("config.toml");
        fs::write(&path, "[thresholds]\nthrottle_warn = 0.05\nmem_warn = 0.85\n").unwrap();
        assert_eq!(
            load(Some(&path)).unwrap(),
            Thresholds { throttle_warn: 0.05, mem_warn: 0.85, ..Thresholds::default() }
        );
    }

    #[test]
    fn full_file_overrides_every_key() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("config.toml");
        fs::write(
            &path,
            "[thresholds]\n\
             throttle_warn = 0.05\nthrottle_crit = 0.20\n\
             mem_warn = 0.85\nmem_crit = 0.95\n\
             mem_pressure_warn = 5.0\nio_pressure_warn = 15.0\n\
             restart_loop_deaths = 4\n",
        )
        .unwrap();
        assert_eq!(
            load(Some(&path)).unwrap(),
            Thresholds {
                throttle_warn: 0.05,
                throttle_crit: 0.20,
                mem_warn: 0.85,
                mem_crit: 0.95,
                mem_pressure_warn: 5.0,
                io_pressure_warn: 15.0,
                restart_loop_deaths: 4,
            },
        );
    }

    #[test]
    fn invalid_files_name_the_path_and_key() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("config.toml");
        for (file, key) in [
            ("[thresholds]\nmem_warn = '85%'", "mem_warn"),
            ("[thresholds]\nmem_warn = ", "mem_warn"),
            ("[thresholds]\nmem_wran = 0.85", "thresholds.mem_wran"),
            ("[tresholds]\nmem_warn = 0.85", "tresholds"),
            ("[thresholds]\nmem_warn = nan", "thresholds.mem_warn"),
            ("[thresholds]\nmem_pressure_warn = 101", "thresholds.mem_pressure_warn"),
            ("[thresholds]\nmem_crit = 0.85", "thresholds.mem_crit"),
            ("[thresholds]\nrestart_loop_deaths = 0", "thresholds.restart_loop_deaths"),
        ] {
            fs::write(&path, file).unwrap();
            let message = format!("{:#}", load(Some(&path)).unwrap_err());
            assert!(message.contains(path.to_str().unwrap()), "{message}");
            assert!(message.contains(key), "{message}");
        }
    }
}
