//! Drawing. Reads application state and the display time zone. Ratatui may
//! update the scroll offsets in `TableState`.

use super::app::{App, Tab, Theme};
use crate::monitor::Report;
use boxdoc_core::report::local;
use boxdoc_core::rules::{Finding, Severity, bytes};
use boxdoc_core::sample::Mode;
use boxdoc_core::store::Crash;
use jiff::tz::TimeZone;
use ratatui::Frame;
use ratatui::layout::{Constraint, Layout, Rect};
use ratatui::style::{Color, Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, Cell, Clear, Paragraph, Row, Sparkline, Table, Tabs, Wrap};

pub fn render(frame: &mut Frame, app: &mut App, time_zone: Option<&TimeZone>) {
    let [header, tabs, body, footer] = Layout::vertical([
        Constraint::Length(1),
        Constraint::Length(1),
        Constraint::Min(5),
        Constraint::Length(1),
    ])
    .areas(frame.area());

    frame.render_widget(header_line(app), header);
    let selected = if app.tab == Tab::Doctor { 0 } else { 1 };
    frame.render_widget(
        Tabs::new(["1 Doctor", "2 Crashes"])
            .select(selected)
            .highlight_style(Style::new().add_modifier(Modifier::REVERSED)),
        tabs,
    );
    match app.tab {
        Tab::Doctor => render_doctor(frame, app, body),
        Tab::Crashes => render_crashes(frame, app, body, time_zone),
    }
    frame.render_widget(footer_line(app), footer);
    if app.show_help {
        render_help(frame, app.theme);
    }
}

fn sev_style(theme: Theme, severity: Severity) -> Style {
    let base = match severity {
        Severity::Crit | Severity::Warn => Style::new().add_modifier(Modifier::BOLD),
        _ => Style::new(),
    };
    if !theme.color {
        return base;
    }
    base.fg(match severity {
        Severity::Crit => Color::Red,
        Severity::Warn => Color::Yellow,
        Severity::Info => Color::Cyan,
        Severity::Ok => Color::Green,
    })
}

fn header_line(app: &App) -> Line<'static> {
    let count = |severity| app.reports.iter().filter(|report| report.worst == severity).count();
    let mode = match app.mode {
        Mode::Cgroup => "cgroup v2",
        Mode::Api => "API only",
    };
    // Most important first, host last: on a narrow terminal the host gets cut, not the counts.
    Line::from(format!(
        " boxdoc {} │ {} CRIT {} WARN of {} │ {} │ {}",
        app.version,
        count(Severity::Crit),
        count(Severity::Warn),
        app.reports.len(),
        mode,
        app.host,
    ))
    .style(Style::new().add_modifier(Modifier::BOLD))
}

fn footer_line(app: &App) -> Line<'static> {
    if let Some(err) = &app.error {
        let style = if app.theme.color { Style::new().fg(Color::Red) } else { Style::new() };
        return Line::from(format!(" error: {err}")).style(style);
    }
    Line::from(" ↑↓/jk move · Tab switch · ? help · q quit").style(Style::new().add_modifier(Modifier::DIM))
}

fn render_doctor(frame: &mut Frame, app: &mut App, area: Rect) {
    let [list, detail] =
        Layout::horizontal([Constraint::Percentage(45), Constraint::Percentage(55)]).areas(area);
    let theme = app.theme;
    let rows = app.reports.iter().map(|report| {
        Row::new([
            Cell::from(report.worst.tag()).style(sev_style(theme, report.worst)),
            Cell::from(report.facts.name.clone()),
            Cell::from(report.cpu_pct.map_or("-".into(), |cpu_pct| format!("{cpu_pct:.0}%"))),
            Cell::from(mem_text(report)),
        ])
    });
    let table = Table::new(
        rows,
        [Constraint::Length(4), Constraint::Fill(1), Constraint::Length(5), Constraint::Length(11)],
    )
    .header(Row::new(["", "NAME", "CPU", "MEM/LIMIT"]).style(Style::new().add_modifier(Modifier::BOLD)))
    .row_highlight_style(Style::new().add_modifier(Modifier::REVERSED))
    .block(Block::bordered().title(" Containers "));
    frame.render_stateful_widget(table, list, &mut app.doctor_state);

    let Some(report) = app.selected_report() else {
        let msg = if app.reports.is_empty() { "No running containers." } else { "" };
        frame.render_widget(Paragraph::new(msg).block(Block::bordered()), detail);
        return;
    };
    let [text_area, spark_area] = Layout::vertical([Constraint::Min(3), Constraint::Length(4)]).areas(detail);
    let mut lines = vec![
        Line::from(format!("{} · {}", report.facts.image, report.facts.status)),
        Line::from(format!("limits: {}", limits_text(report))),
        Line::default(),
    ];
    if report.findings.is_empty() {
        lines.push(Line::from(Span::styled("[OK] No problems found.", sev_style(theme, Severity::Ok))));
    }
    for finding in &report.findings {
        push_finding(&mut lines, finding, theme);
    }
    if app.mode == Mode::Api {
        lines.push(
            Line::from("API-only mode: OOM-kill counts and pressure (PSI) are unavailable.").style(dim()),
        );
    }
    frame.render_widget(
        Paragraph::new(lines)
            .wrap(Wrap { trim: false })
            .block(Block::bordered().title(format!(" {} ", report.facts.name))),
        text_area,
    );
    frame.render_widget(
        memory_sparkline(&report.mem_history, report.facts.limits.memory_bytes, " memory, last minute "),
        spark_area,
    );
}

fn render_crashes(frame: &mut Frame, app: &mut App, area: Rect, time_zone: Option<&TimeZone>) {
    if !app.recorder_seen {
        let text = vec![
            Line::from("No crash history yet."),
            Line::default(),
            Line::from("Crashes are recorded by a small background process. Start it with:"),
            Line::from("    boxdoc record"),
            Line::from("or install it as a service (see the README)."),
        ];
        frame.render_widget(Paragraph::new(text).block(Block::bordered().title(" Crashes ")), area);
        return;
    }
    let fallback = TimeZone::UTC;
    let (time_zone, when_label) = match time_zone {
        Some(zone) => (zone, "WHEN (LOCAL)"),
        None => (&fallback, "WHEN (UTC)"),
    };
    let [list, detail] =
        Layout::horizontal([Constraint::Percentage(45), Constraint::Percentage(55)]).areas(area);
    let rows = app.crashes.iter().map(|crash| {
        Row::new([
            Cell::from(local(crash.unix_ts_ms, time_zone, false)),
            Cell::from(crash.name.clone()),
            Cell::from(crash.exit_code.to_string()),
        ])
    });
    let table = Table::new(rows, [Constraint::Length(19), Constraint::Fill(1), Constraint::Length(4)])
        .header(Row::new([when_label, "CONTAINER", "EXIT"]).style(Style::new().add_modifier(Modifier::BOLD)))
        .row_highlight_style(Style::new().add_modifier(Modifier::REVERSED))
        .block(Block::bordered().title(format!(" Crashes ({}) ", app.crashes.len())));
    frame.render_stateful_widget(table, list, &mut app.crash_state);

    match &app.crash_detail {
        Some(crash) => render_crash_detail(frame, crash, app.theme, detail),
        None => frame.render_widget(Paragraph::new("No crash selected.").block(Block::bordered()), detail),
    }
}

fn render_crash_detail(frame: &mut Frame, crash: &Crash, theme: Theme, area: Rect) {
    let [text_area, spark_area] = Layout::vertical([Constraint::Min(3), Constraint::Length(4)]).areas(area);
    let crit = sev_style(theme, Severity::Crit);
    let mut lines = vec![
        Line::from(Span::styled(crash.reason.summary(), crit)),
        Line::from(format!("exit code {} · image {}", crash.facts.exit_code, crash.image)),
    ];
    if !crash.reason.advice().is_empty() {
        lines.push(Line::from(format!("Fix: {}", crash.reason.advice())));
    }
    for finding in &crash.findings {
        lines.push(Line::default());
        push_finding(&mut lines, finding, theme);
    }
    if !crash.logs.is_empty() {
        lines.push(Line::default());
        lines.push(Line::from("Last log lines:").style(Style::new().add_modifier(Modifier::BOLD)));
        // Show the end of the log; it's where the cause usually is.
        let skip = crash.logs.len().saturating_sub(10);
        lines.extend(crash.logs.iter().skip(skip).map(|l| Line::from(l.clone()).style(dim())));
    }
    frame.render_widget(
        Paragraph::new(lines)
            .wrap(Wrap { trim: false })
            .block(Block::bordered().title(format!(" #{} {} ", crash.id, crash.name))),
        text_area,
    );
    let history: Vec<u64> = crash.samples.iter().filter_map(|sample| sample.mem_bytes).collect();
    frame.render_widget(
        memory_sparkline(&history, crash.limits.memory_bytes, " memory before it died "),
        spark_area,
    );
}

fn push_finding(lines: &mut Vec<Line<'static>>, finding: &Finding, theme: Theme) {
    lines.push(Line::from(vec![
        Span::styled(format!("[{}] ", finding.severity.tag()), sev_style(theme, finding.severity)),
        Span::styled(finding.title.clone(), Style::new().add_modifier(Modifier::BOLD)),
    ]));
    lines.push(Line::from(finding.detail.clone()));
    lines.push(Line::from(format!("Fix: {}", finding.fix)).style(dim()));
}

fn memory_sparkline<'a>(data: &'a [u64], limit: Option<u64>, title: &str) -> Sparkline<'a> {
    let title = match data.iter().max() {
        Some(peak) => format!("{title}(peak {}) ", bytes(*peak)),
        None => format!("{title}(no samples yet) "),
    };
    let scale = limit.map_or_else(|| " no limit ".into(), |limit| format!(" limit {} ", bytes(limit)));
    let sparkline = Sparkline::default().data(data).block(Block::bordered().title(title).title_bottom(scale));
    match limit {
        Some(limit) => sparkline.max(limit),
        None => sparkline,
    }
}

fn render_help(frame: &mut Frame, theme: Theme) {
    let area = centered(frame.area(), 52, 14);
    let text = vec![
        Line::from("Keys").style(Style::new().add_modifier(Modifier::BOLD)),
        Line::from("  ↑ ↓ / j k     move"),
        Line::from("  g / G         first / last"),
        Line::from("  Tab, 1, 2     switch tab"),
        Line::from("  ?             this help"),
        Line::from("  Esc           close help"),
        Line::from("  q, Ctrl-C     quit"),
        Line::default(),
        Line::from("Severity"),
        Line::from(vec![
            Span::styled("  CRIT ", sev_style(theme, Severity::Crit)),
            Span::styled("WARN ", sev_style(theme, Severity::Warn)),
            Span::styled("INFO ", sev_style(theme, Severity::Info)),
            Span::styled("OK", sev_style(theme, Severity::Ok)),
        ]),
    ];
    frame.render_widget(Clear, area);
    frame.render_widget(Paragraph::new(text).block(Block::bordered().title(" Help ")), area);
}

fn centered(area: Rect, width: u16, height: u16) -> Rect {
    let width = width.min(area.width);
    let height = height.min(area.height);
    Rect::new(area.x + (area.width - width) / 2, area.y + (area.height - height) / 2, width, height)
}

fn dim() -> Style {
    Style::new().add_modifier(Modifier::DIM)
}

/// Compact memory for the table column, e.g. `120M/256M`.
fn mem_text(report: &Report) -> String {
    match (report.mem_bytes, report.facts.limits.memory_bytes) {
        (Some(mem), Some(l)) => format!("{}/{}", short_bytes(mem), short_bytes(l)),
        (Some(mem), None) => format!("{}/-", short_bytes(mem)),
        _ => "-".into(),
    }
}

fn short_bytes(input_size: u64) -> String {
    const UNITS: [&str; 5] = ["B", "K", "M", "G", "T"];
    let mut value = input_size as f64;
    let mut unit_index = 0;
    while value >= 1024.0 && unit_index < UNITS.len() - 1 {
        value /= 1024.0;
        unit_index += 1;
    }
    if value < 10.0 && unit_index > 0 {
        format!("{value:.1}{}", UNITS[unit_index])
    } else {
        format!("{value:.0}{}", UNITS[unit_index])
    }
}

fn limits_text(report: &Report) -> String {
    let mem = report
        .facts
        .limits
        .memory_bytes
        .map_or("no memory limit".into(), |mem_limit| format!("memory {}", bytes(mem_limit)));
    let cpu = report.facts.limits.cpus.map_or("no CPU limit".into(), |cpus| format!("{cpus:.2} CPUs"));
    format!("{mem}, {cpu}")
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tui::app::Action;
    use crate::tui::app::tests::sample_app;
    use boxdoc_core::exit::{ExitFacts, classify};
    use boxdoc_core::sample::{Limits, Sample};
    use ratatui::{Terminal, backend::TestBackend};

    fn draw(app: &mut App, width: u16, height: u16) -> Terminal<TestBackend> {
        let mut terminal = Terminal::new(TestBackend::new(width, height)).unwrap();
        let time_zone = jiff::tz::offset(10).to_time_zone();
        terminal.draw(|frame| render(frame, app, Some(&time_zone))).unwrap();
        terminal
    }

    #[test]
    fn short_bytes_fit_the_column() {
        assert_eq!(short_bytes(512), "512B");
        assert_eq!(short_bytes(120 << 20), "120M");
        assert_eq!(short_bytes(1536 << 20), "1.5G");
    }

    #[test]
    fn doctor_sparkline_scales_to_the_limit_or_the_peak() {
        let mut app = sample_app();
        app.reports[0].mem_history = vec![8 << 20, 56 << 20];
        for (limit, top_bars, scale_label) in
            [(Some(64 << 20), "│ ▆", " limit 64.0 MiB "), (None, "│ █", " no limit ")]
        {
            app.reports[0].facts.limits.memory_bytes = limit;
            let terminal = draw(&mut app, 80, 24);
            let screen = terminal.backend().to_string();
            let (_, sparkline) = screen.split_once(" memory, last minute ").unwrap();
            assert!(sparkline.contains(top_bars), "{screen}");
            assert!(sparkline.contains("│▂█"), "{screen}");
            assert!(sparkline.contains(scale_label), "{screen}");
        }
    }

    #[test]
    fn doctor_tab() {
        let mut app = sample_app();
        insta::assert_snapshot!(draw(&mut app, 110, 24).backend());
    }

    /// The minimum size we promise to support.
    #[test]
    fn doctor_tab_at_80x24() {
        let mut app = sample_app();
        insta::assert_snapshot!(draw(&mut app, 80, 24).backend());
    }

    #[test]
    fn crashes_tab_with_detail() {
        let mut app = sample_app();
        app.apply(Action::SwitchTab);
        let facts = ExitFacts { exit_code: 137, oom_killed: true, ..Default::default() };
        app.crash_detail = Some(Crash {
            id: 7,
            unix_ts_ms: 1_796_122_100_000,
            container_id: "abc".into(),
            name: "worker".into(),
            image: "worker:3".into(),
            facts,
            reason: classify(facts),
            limits: Limits { memory_bytes: Some(64 << 20), cpus: None },
            samples: (0..20u64)
                .map(|i| Sample {
                    unix_ts_ms: i * 2000,
                    mem_bytes: Some((20 + i * 2) << 20),
                    ..Default::default()
                })
                .collect(),
            findings: vec![],
            logs: vec!["loading batch 41".into(), "loading batch 42".into()],
        });
        insta::assert_snapshot!(draw(&mut app, 110, 24).backend());
    }

    #[test]
    fn crashes_tab_labels_the_utc_fallback() {
        let mut app = sample_app();
        app.apply(Action::SwitchTab);
        app.recorder_seen = true;
        let mut terminal = Terminal::new(TestBackend::new(80, 24)).unwrap();
        terminal.draw(|frame| render(frame, &mut app, None)).unwrap();
        assert!(terminal.backend().to_string().contains("WHEN (UTC)"));
    }

    #[test]
    fn crashes_tab_before_recorder_runs() {
        let mut app = sample_app();
        app.recorder_seen = false;
        app.apply(Action::SwitchTab);
        insta::assert_snapshot!(draw(&mut app, 80, 24).backend());
    }

    #[test]
    fn help_overlay() {
        let mut app = sample_app();
        app.apply(Action::ToggleHelp);
        insta::assert_snapshot!(draw(&mut app, 80, 24).backend());
    }

    #[test]
    fn header_shows_the_crate_version() {
        let mut app = App::new("unix:///var/run/docker.sock".into(), Mode::Cgroup, Theme { color: false });
        let screen = draw(&mut app, 110, 24).backend().to_string();
        assert!(screen.contains(&format!("boxdoc {}", env!("CARGO_PKG_VERSION"))), "{screen}");
    }
}
