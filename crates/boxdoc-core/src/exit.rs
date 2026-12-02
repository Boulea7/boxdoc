//! Explaining why a container stopped.
//!
//! The exit code alone is ambiguous: 137 (128 + SIGKILL) can mean the memory
//! limit was hit, the *host* ran out of memory, or someone ran `docker kill`.
//! We combine it with the `OOMKilled` flag and with the events that came just
//! before the `die` event (`oom`, and `kill` with its `signal` attribute).

use serde::{Deserialize, Serialize};

/// What we know about one container death.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ExitFacts {
    pub exit_code: i64,
    /// `State.OOMKilled` from inspect (false if the container was already removed).
    pub oom_killed: bool,
    /// An `oom` event arrived for this container shortly before it died.
    pub saw_oom_event: bool,
    /// Signal of the last `kill` event the engine sent (e.g. 15 from `docker stop`,
    /// 9 from `docker kill` or a stop timeout).
    pub engine_kill_signal: Option<i64>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum ExitReason {
    /// Exit code 0.
    Clean,
    /// Killed by the kernel for exceeding the container's memory limit.
    OomLimit,
    /// SIGKILL sent by the engine: `docker kill`, or `docker stop` timing out.
    EngineKill,
    /// SIGKILL with no OOM flag and no engine kill: most likely the host ran out
    /// of memory (Docker reports `OOMKilled: false` in that case) or another
    /// process sent SIGKILL.
    UnexplainedSigkill,
    /// SIGTERM: normally a graceful stop.
    Terminated { by_engine: bool },
    /// Killed by another signal.
    Signal { signal: i64 },
    /// The application exited with a non-zero code by itself.
    AppError { code: i64 },
}

pub fn classify(fact: ExitFacts) -> ExitReason {
    const SIGKILL: i64 = 9;
    const SIGTERM: i64 = 15;
    match fact.exit_code {
        0 => ExitReason::Clean,
        _ if fact.oom_killed || fact.saw_oom_event => ExitReason::OomLimit,
        137 if fact.engine_kill_signal == Some(SIGKILL) => ExitReason::EngineKill,
        137 => ExitReason::UnexplainedSigkill,
        143 => ExitReason::Terminated { by_engine: fact.engine_kill_signal == Some(SIGTERM) },
        exit_code if (129..=159).contains(&exit_code) => ExitReason::Signal { signal: exit_code - 128 },
        exit_code => ExitReason::AppError { code: exit_code },
    }
}

impl ExitReason {
    /// Is this something the user should worry about?
    pub fn is_crash(self) -> bool {
        !matches!(self, ExitReason::Clean | ExitReason::EngineKill | ExitReason::Terminated { .. })
    }

    pub fn summary(self) -> String {
        match self {
            ExitReason::Clean => "Exited normally (code 0).".into(),
            ExitReason::OomLimit => "Killed for exceeding its memory limit (OOM).".into(),
            ExitReason::EngineKill => {
                "Force-killed by the engine (docker kill, or docker stop timed out).".into()
            }
            ExitReason::UnexplainedSigkill => {
                "Killed with SIGKILL, but not for its own memory limit. Most likely the host ran out of memory."
                    .into()
            }
            ExitReason::Terminated { by_engine: true } => "Stopped gracefully (docker stop).".into(),
            ExitReason::Terminated { by_engine: false } => "Received SIGTERM and stopped.".into(),
            ExitReason::Signal { signal } => format!("Killed by signal {signal}."),
            ExitReason::AppError { code } => format!("The application exited with error code {code}."),
        }
    }

    pub fn advice(self) -> &'static str {
        match self {
            ExitReason::OomLimit => {
                "Raise the memory limit (--memory) or reduce the app's memory use; check the lead-up chart for a leak."
            }
            ExitReason::UnexplainedSigkill => {
                "Check the host kernel log (journalctl -k | grep -i oom) and set memory limits on unbounded containers."
            }
            ExitReason::EngineKill => {
                "If this was docker stop, the app ignored SIGTERM; handle it to shut down cleanly."
            }
            ExitReason::AppError { .. } => "Read the last log lines; the app reported the failure itself.",
            ExitReason::Signal { signal: 11 } => {
                "Segmentation fault: a bug or native-library crash in the app."
            }
            _ => "",
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn facts(exit_code: i64) -> ExitFacts {
        ExitFacts { exit_code, ..Default::default() }
    }

    #[test]
    fn classifies_the_137_cases_separately() {
        assert_eq!(classify(ExitFacts { oom_killed: true, ..facts(137) }), ExitReason::OomLimit);
        assert_eq!(classify(ExitFacts { saw_oom_event: true, ..facts(137) }), ExitReason::OomLimit);
        assert_eq!(classify(ExitFacts { engine_kill_signal: Some(9), ..facts(137) }), ExitReason::EngineKill);
        assert_eq!(classify(facts(137)), ExitReason::UnexplainedSigkill);
    }

    #[test]
    fn classifies_other_codes() {
        assert_eq!(classify(facts(0)), ExitReason::Clean);
        assert_eq!(
            classify(ExitFacts { engine_kill_signal: Some(15), ..facts(143) }),
            ExitReason::Terminated { by_engine: true }
        );
        assert_eq!(classify(facts(139)), ExitReason::Signal { signal: 11 });
        assert_eq!(classify(facts(1)), ExitReason::AppError { code: 1 });
    }

    #[test]
    fn only_real_failures_count_as_crashes() {
        assert!(!classify(facts(0)).is_crash());
        assert!(!classify(ExitFacts { engine_kill_signal: Some(15), ..facts(143) }).is_crash());
        assert!(classify(facts(1)).is_crash());
        assert!(classify(ExitFacts { oom_killed: true, ..facts(137) }).is_crash());
    }
}
