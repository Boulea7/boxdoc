//! TUI state and input handling. No drawing and no I/O here, so it is easy to test.

use crate::monitor::Report;
use boxdoc_core::sample::Mode;
use boxdoc_core::store::{Crash, CrashSummary};
use ratatui::crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use ratatui::widgets::TableState;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Tab {
    Doctor,
    Crashes,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Action {
    Quit,
    Next,
    Prev,
    First,
    Last,
    SwitchTab,
    ShowTab(Tab),
    ToggleHelp,
    CloseOverlay,
}

pub fn map_key(key: KeyEvent) -> Option<Action> {
    let ctrl = key.modifiers.contains(KeyModifiers::CONTROL);
    Some(match key.code {
        KeyCode::Char('c') if ctrl => Action::Quit,
        KeyCode::Char('q') => Action::Quit,
        KeyCode::Esc => Action::CloseOverlay,
        KeyCode::Down | KeyCode::Char('j') => Action::Next,
        KeyCode::Up | KeyCode::Char('k') => Action::Prev,
        KeyCode::Home | KeyCode::Char('g') => Action::First,
        KeyCode::End | KeyCode::Char('G') => Action::Last,
        KeyCode::Tab | KeyCode::BackTab => Action::SwitchTab,
        KeyCode::Char('1') => Action::ShowTab(Tab::Doctor),
        KeyCode::Char('2') => Action::ShowTab(Tab::Crashes),
        KeyCode::Char('?') => Action::ToggleHelp,
        _ => return None,
    })
}

/// Colours on or off. Meaning is always carried by text tags too.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Theme {
    pub color: bool,
}

impl Theme {
    /// Follows <https://no-color.org>: any non-empty NO_COLOR disables colour.
    pub fn from_env() -> Self {
        Self { color: std::env::var_os("NO_COLOR").is_none_or(|value| value.is_empty()) }
    }
}

pub struct App {
    pub tab: Tab,
    pub reports: Vec<Report>,
    pub doctor_state: TableState,
    pub crashes: Vec<CrashSummary>,
    pub crash_state: TableState,
    /// Full record of the selected crash, loaded on demand.
    pub crash_detail: Option<Crash>,
    pub mode: Mode,
    pub host: String,
    pub show_help: bool,
    /// Latest error from the background sampler, shown in the footer.
    pub error: Option<String>,
    /// Whether a crash database exists (i.e. the recorder has run).
    pub recorder_seen: bool,
    pub theme: Theme,
    /// Shown in the header. A field (not env! in ui.rs) so tests can pin it
    pub version: &'static str,
    pub should_quit: bool,
}

impl App {
    pub fn new(host: String, mode: Mode, theme: Theme) -> Self {
        Self {
            tab: Tab::Doctor,
            reports: Vec::new(),
            doctor_state: TableState::default(),
            crashes: Vec::new(),
            crash_state: TableState::default(),
            crash_detail: None,
            mode,
            host,
            show_help: false,
            error: None,
            recorder_seen: false,
            theme,
            version: env!("CARGO_PKG_VERSION"),
            should_quit: false,
        }
    }

    pub fn selected_report(&self) -> Option<&Report> {
        self.reports.get(self.doctor_state.selected()?)
    }

    pub fn selected_crash_id(&self) -> Option<i64> {
        self.crashes.get(self.crash_state.selected()?).map(|crash| crash.id)
    }

    /// Replace the report list, keeping the same container selected even if
    /// it moved because the sort order changed.
    pub fn set_reports(&mut self, reports: Vec<Report>) {
        let selected_id = self.selected_report().map(|report| report.facts.id.clone());
        self.reports = reports;
        let idx = selected_id.and_then(|id| self.reports.iter().position(|report| report.facts.id == id));
        select(&mut self.doctor_state, idx, self.reports.len());
    }

    pub fn set_crashes(&mut self, crashes: Vec<CrashSummary>) {
        let selected_id = self.selected_crash_id();
        self.crashes = crashes;
        let idx = selected_id.and_then(|id| self.crashes.iter().position(|crash| crash.id == id));
        select(&mut self.crash_state, idx, self.crashes.len());
    }

    pub fn apply(&mut self, action: Action) {
        match action {
            Action::Quit => self.should_quit = true,
            Action::ToggleHelp => self.show_help = !self.show_help,
            Action::CloseOverlay if self.show_help => self.show_help = false,
            Action::CloseOverlay => self.should_quit = true,
            Action::SwitchTab => {
                self.tab = if self.tab == Tab::Doctor { Tab::Crashes } else { Tab::Doctor };
            }
            Action::ShowTab(tab) => self.tab = tab,
            Action::Next | Action::Prev | Action::First | Action::Last => {
                let (state, len) = match self.tab {
                    Tab::Doctor => (&mut self.doctor_state, self.reports.len()),
                    Tab::Crashes => (&mut self.crash_state, self.crashes.len()),
                };
                move_selection(state, len, action);
            }
        }
    }
}

/// Select `idx`, or the first row if it's gone, or nothing if the list is empty.
fn select(state: &mut TableState, idx: Option<usize>, len: usize) {
    state.select(if len == 0 { None } else { Some(idx.unwrap_or(0).min(len - 1)) });
}

fn move_selection(state: &mut TableState, len: usize, action: Action) {
    if len == 0 {
        return;
    }
    let cur = state.selected().unwrap_or(0);
    let next = match action {
        Action::Next => (cur + 1).min(len - 1),
        Action::Prev => cur.saturating_sub(1),
        Action::First => 0,
        Action::Last => len - 1,
        _ => cur,
    };
    state.select(Some(next));
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use crate::engine::Facts;
    use boxdoc_core::exit::ExitReason;
    use boxdoc_core::rules::{Finding, Severity};
    use boxdoc_core::sample::Limits;

    pub fn report(id: &str, name: &str, worst: Severity) -> Report {
        let findings = match worst {
            Severity::Crit => vec![Finding {
                rule: "cpu-throttle".into(),
                severity: Severity::Crit,
                title: "Hitting its CPU limit".into(),
                detail: "Throttled in 41% of CPU periods over 58 s; paused for 11.9 s in total. Average use 0.49 of 0.50 CPUs.".into(),
                fix: "Raise --cpus or reduce the work done in this container.".into(),
            }],
            Severity::Info => vec![Finding {
                rule: "no-memory-limit".into(),
                severity: Severity::Info,
                title: "No memory limit".into(),
                detail: "This container can use all host memory.".into(),
                fix: "Set --memory.".into(),
            }],
            _ => vec![],
        };
        Report {
            facts: Facts {
                id: id.into(),
                name: name.into(),
                image: format!("{name}:latest"),
                status: "running".into(),
                running: true,
                limits: Limits { memory_bytes: Some(256 << 20), cpus: Some(0.5) },
                ..Default::default()
            },
            cpu_pct: Some(49.0),
            mem_bytes: Some(120 << 20),
            worst,
            findings,
            mem_history: [100u64, 110, 115, 120, 118, 120].iter().map(|m| m << 20).collect(),
        }
    }

    pub fn sample_app() -> App {
        let mut app = App::new("unix:///var/run/docker.sock".into(), Mode::Cgroup, Theme { color: true });
        app.version = "0.0.0";
        app.set_reports(vec![
            report("a", "api", Severity::Crit),
            report("b", "db", Severity::Info),
            report("c", "cache", Severity::Ok),
        ]);
        app.recorder_seen = true;
        app.set_crashes(vec![CrashSummary {
            id: 7,
            unix_ts_ms: 1_796_122_100_000,
            name: "worker".into(),
            exit_code: 137,
            reason: ExitReason::OomLimit,
        }]);
        app
    }

    fn key(code: KeyCode) -> KeyEvent {
        KeyEvent::new(code, KeyModifiers::NONE)
    }

    #[test]
    fn navigation_is_clamped() {
        let mut app = sample_app();
        app.apply(Action::Prev);
        assert_eq!(app.doctor_state.selected(), Some(0));
        app.apply(Action::Last);
        app.apply(Action::Next);
        assert_eq!(app.doctor_state.selected(), Some(2));
    }

    #[test]
    fn selection_follows_the_container_across_reorders() {
        let mut app = sample_app();
        app.apply(Action::Next); // db
        app.set_reports(vec![report("b", "db", Severity::Crit), report("a", "api", Severity::Ok)]);
        assert_eq!(app.selected_report().unwrap().facts.name, "db");
        app.set_reports(vec![]);
        assert_eq!(app.doctor_state.selected(), None);
    }

    #[test]
    fn esc_closes_help_before_quitting() {
        let mut app = sample_app();
        app.apply(map_key(key(KeyCode::Char('?'))).unwrap());
        app.apply(map_key(key(KeyCode::Esc)).unwrap());
        assert!(!app.show_help && !app.should_quit);
        app.apply(map_key(key(KeyCode::Esc)).unwrap());
        assert!(app.should_quit);
    }

    #[test]
    fn keys_switch_tabs() {
        let mut app = sample_app();
        app.apply(map_key(key(KeyCode::Tab)).unwrap());
        assert_eq!(app.tab, Tab::Crashes);
        app.apply(map_key(key(KeyCode::Char('1'))).unwrap());
        assert_eq!(app.tab, Tab::Doctor);
        assert_eq!(map_key(KeyEvent::new(KeyCode::Char('c'), KeyModifiers::CONTROL)), Some(Action::Quit));
    }
}
