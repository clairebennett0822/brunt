use std::time::Duration;

use brunt_engine::{LoadModel, Phase};
use brunt_stats::{BodySample, ErrorKind, RequestSample, ResponseSample, Stats};
use ratatui::Frame;
use ratatui::layout::{Alignment, Constraint, Layout, Margin, Rect};
use ratatui::style::{Color, Modifier, Style, Stylize};
use ratatui::symbols::Marker;
use ratatui::text::{Line, Span};
use ratatui::widgets::{
    Axis, Block, Chart, Dataset, GraphType, LineGauge, List, ListState, Paragraph, Row, Table, Wrap,
};

use crate::app::{App, Failures, Resent};
use crate::history::{CAPACITY, Point};
use crate::text::{latency, wrap};

const P50: Color = Color::Cyan;
const P99: Color = Color::Magenta;

pub(crate) fn draw(frame: &mut Frame, app: &mut App) {
    let [header, content, footer] = Layout::vertical([
        Constraint::Length(2),
        Constraint::Min(0),
        Constraint::Length(1),
    ])
    .areas(frame.area());
    draw_header(frame, header, app);
    draw_footer(frame, footer, app);
    let can_edit = app.selected_source().is_some();
    match &mut app.inspector {
        None => draw_dashboard(frame, content, app),
        Some(failures) => {
            let names: Vec<_> = app.result.steps.iter().map(|step| &*step.name).collect();
            draw_failures(frame, content, failures, &names, can_edit);
        }
    }
}

fn draw_header(frame: &mut Frame, area: Rect, app: &App) {
    let [title_area, progress_area] = Layout::vertical([Constraint::Length(1); 2]).areas(area);
    let users = if app.vus == 1 { "user" } else { "users" };
    let load = match app.model {
        LoadModel::FixedConcurrency { .. } => format!("{} virtual {users}", app.vus),
        LoadModel::FixedRate { rps, .. } => {
            format!("{rps} requests/s, up to {} virtual {users}", app.vus)
        }
    };
    let title = Line::from(vec![
        " brunt ".bold().reversed(),
        " ".into(),
        one_line(&app.title).bold(),
        format!("  {load}").into(),
    ]);
    frame.render_widget(title, title_area);

    let seconds = |time: Duration| format!("{:.0}s", time.as_secs_f64().floor());
    let share = app.result.elapsed.as_secs_f64() / app.duration.as_secs_f64();
    let time = format!(
        "{} / {}",
        seconds(app.result.elapsed),
        seconds(app.duration)
    );
    let (label, color) = match app.phase {
        Phase::Setup => ("Setting up".to_owned(), Color::Yellow),
        Phase::Warmup => (
            format!("Warming up for {}", seconds(app.warmup)),
            Color::Yellow,
        ),
        Phase::Measuring => (format!("Measuring {time}"), Color::Green),
        Phase::Finishing => ("Waiting for the last responses".to_owned(), Color::Yellow),
        Phase::Finished | Phase::Aborted => (format!("Finished {time}"), Color::Blue),
    };
    let progress = LineGauge::default()
        .label(label)
        .ratio(share.clamp(0.0, 1.0))
        .filled_style(Style::new().fg(color));
    frame.render_widget(progress, progress_area.inner(Margin::new(1, 0)));
}

fn draw_footer(frame: &mut Frame, area: Rect, app: &App) {
    let mut keys = Vec::new();
    match &app.inspector {
        None => {
            if app.result.failures.iter().len() > 0 {
                keys.push(("Enter", "inspect failures"));
            }
            if app.is_running() {
                keys.push(("+/-", "virtual users"));
            }
        }
        Some(failures) => {
            keys.push(("↑/↓", "select"));
            keys.push(("PgUp/PgDn", "scroll"));
            if app.selected_source().is_some() {
                keys.push(("e", "edit & resend"));
            }
            let back = if failures.resent.is_some() {
                "original"
            } else {
                "dashboard"
            };
            keys.push(("Esc", back));
        }
    }
    keys.push(("q", "quit"));
    let mut spans = Vec::new();
    for (key, action) in keys {
        spans.push(format!(" [{key}]").bold());
        spans.push(format!(" {action} ").into());
    }
    frame.render_widget(Line::from(spans), area);
}

fn draw_dashboard(frame: &mut Frame, area: Rect, app: &App) {
    let warnings: Vec<_> = app
        .result
        .client_bottleneck
        .iter()
        .chain(&app.result.warnings)
        .map(|warning| Line::from(format!("Warning: {warning}")).yellow())
        .collect();
    // Two lines each are enough for most warnings on a common terminal.
    let warning_lines = u16::try_from(warnings.len() * 2).unwrap_or(u16::MAX);
    let steps = u16::try_from(app.result.steps.len()).unwrap_or(u16::MAX);
    let [numbers, chart, step_table, warning_area] = Layout::vertical([
        Constraint::Length(6),
        Constraint::Min(6),
        Constraint::Length(steps.saturating_add(3).min(area.height / 3)),
        Constraint::Length(warning_lines.min(area.height / 4)),
    ])
    .areas(area);
    draw_numbers(frame, numbers, app);
    draw_chart(frame, chart, app);
    draw_steps(frame, step_table, app);
    frame.render_widget(
        Paragraph::new(warnings).wrap(Wrap { trim: true }),
        warning_area,
    );
}

fn draw_numbers(frame: &mut Frame, area: Rect, app: &App) {
    let [throughput, latencies, failures] = Layout::horizontal([
        Constraint::Percentage(28),
        Constraint::Percentage(36),
        Constraint::Percentage(36),
    ])
    .areas(area);
    let counts = app.summary.counts();
    let total = counts.ok + counts.failed;

    let now = app.history.points().last();
    let rows = vec![
        entry(
            "Now",
            now.map_or("-".into(), |point| format!("{:.0}/s", point.rps)),
        ),
        entry(
            "Average",
            format!("{:.0}/s", rate(total, app.result.elapsed)),
        ),
        entry("OK", counts.ok.to_string()),
        entry("Failed", counts.failed.to_string()),
    ];
    frame.render_widget(Paragraph::new(rows).block(boxed("Requests")), throughput);

    let percentile = |percentile| latency(app.summary.percentile(percentile));
    let rows = vec![
        entry("p50", percentile(50.0)).fg(P50),
        entry("p95", percentile(95.0)),
        entry("p99", percentile(99.0)).fg(P99),
        entry("Max", latency(app.summary.max())),
    ];
    frame.render_widget(Paragraph::new(rows).block(boxed("Latency")), latencies);

    let share = 100.0 * counts.failed as f64 / total.max(1) as f64;
    let mut errors: Vec<_> = app.summary.errors().collect();
    errors.sort_by_key(|(_, count)| std::cmp::Reverse(*count));
    let rows: Vec<_> = if errors.is_empty() {
        vec![Line::from(" None").green()]
    } else {
        errors
            .into_iter()
            .map(|(kind, count)| entry(kind_name(kind), count.to_string()).red())
            .collect()
    };
    let title = format!("Failures {share:.1}%");
    frame.render_widget(Paragraph::new(rows).block(boxed(&title)), failures);
}

fn draw_chart(frame: &mut Frame, area: Rect, app: &App) {
    let points = app.history.points();
    let series = |value: fn(&Point) -> Option<Duration>| -> Vec<(f64, f64)> {
        let millis = |point| value(point).map(|value| value.as_secs_f64() * 1000.0);
        points
            .iter()
            .filter_map(|point| Some((point.at.as_secs_f64(), millis(point)?)))
            .collect()
    };
    let (p50, p99) = (series(|point| point.p50), series(|point| point.p99));
    let highest = p99.iter().map(|(_, millis)| *millis).fold(1.0, f64::max);
    let end = points.last().map_or(0.0, |point| point.at.as_secs_f64());
    let start = (end - CAPACITY as f64).max(0.0);
    let end = end.max(start + 10.0);

    let line = |name, color, data| {
        Dataset::default()
            .name(name)
            .marker(Marker::Braille)
            .graph_type(GraphType::Line)
            .style(Style::new().fg(color))
            .data(data)
    };
    let chart = Chart::new(vec![line("p50", P50, &p50), line("p99", P99, &p99)])
        .block(boxed("Latency by second").title_top(
            Line::from(vec![" p50 ".fg(P50), "p99 ".fg(P99)]).alignment(Alignment::Right),
        ))
        .legend_position(None)
        .x_axis(
            Axis::default()
                .bounds([start, end])
                .labels([format!("{start:.0}s"), format!("{end:.0}s")])
                .style(Style::new().dark_gray()),
        )
        .y_axis(
            Axis::default()
                .bounds([0.0, highest * 1.1])
                .labels([
                    "0".to_owned(),
                    latency(Some(Duration::from_secs_f64(highest * 1.1 / 1000.0))),
                ])
                .style(Style::new().dark_gray()),
        );
    frame.render_widget(chart, area);
}

fn draw_steps(frame: &mut Frame, area: Rect, app: &App) {
    let right = |text: String| Line::from(text).alignment(Alignment::Right);
    let row = |name: &str, stats: &Stats| {
        let counts = stats.counts();
        let failed = right(counts.failed.to_string());
        Row::new(vec![
            Line::from(one_line(name)),
            right(format!(
                "{:.0}",
                rate(counts.ok + counts.failed, app.result.elapsed)
            )),
            right(latency(stats.percentile(50.0))),
            right(latency(stats.percentile(95.0))),
            right(latency(stats.percentile(99.0))),
            if counts.failed > 0 {
                failed.red()
            } else {
                failed
            },
        ])
    };
    let titles = ["requests/s", "p50", "p95", "p99", "failed"];
    let header = std::iter::once(Line::from("name"))
        .chain(titles.into_iter().map(|title| right(title.to_owned())));
    let widths = [
        Constraint::Fill(1),
        Constraint::Length(10),
        Constraint::Length(9),
        Constraint::Length(9),
        Constraint::Length(9),
        Constraint::Length(8),
    ];
    let steps = &app.result.steps;
    let table = Table::new(
        steps.iter().map(|step| row(&step.name, &step.stats)),
        widths,
    )
    .header(Row::new(header).dark_gray())
    .block(boxed("Steps"));
    frame.render_widget(table, area);
}

fn draw_failures(
    frame: &mut Frame,
    area: Rect,
    failures: &mut Failures,
    step_names: &[&str],
    can_edit: bool,
) {
    let [list_area, detail_area] =
        Layout::horizontal([Constraint::Percentage(35), Constraint::Fill(1)]).areas(area);

    let items = failures.samples.iter().map(|sample| {
        let step = step_names.get(sample.step).copied().unwrap_or_default();
        let kind = match &sample.response {
            Some(response) if sample.kind == ErrorKind::HttpStatus => response.status.to_string(),
            _ => kind_name(sample.kind).to_owned(),
        };
        format!("{:.1}s {kind} {}", sample.at.as_secs_f64(), one_line(step))
    });
    let title = format!("{} most recent failures", failures.samples.len());
    let list = List::new(items)
        .block(boxed(&title))
        .highlight_style(Modifier::REVERSED);
    let mut state = ListState::default().with_selected(Some(failures.selected));
    frame.render_stateful_widget(list, list_area, &mut state);

    let block = boxed(match failures.resent {
        None => "Details",
        Some(_) => "Resent",
    });
    let inner = block.inner(detail_area);
    let width = usize::from(inner.width);
    let mut lines = Vec::new();
    match &failures.resent {
        None => {
            let sample = failures.selected();
            push(
                &mut lines,
                &sample.message,
                width,
                Style::new().red().bold(),
            );
            push_exchange(&mut lines, &sample.request, sample.response.as_ref(), width);
            if !can_edit {
                lines.push(Line::default());
                let hint = "Only requests from a file can be edited and sent again.";
                push(&mut lines, hint, width, Style::new().dark_gray());
            }
        }
        Some(Resent::Sending) => push(&mut lines, "Sending...", width, Style::new().yellow()),
        Some(Resent::Done(Err(message))) => {
            push(&mut lines, message, width, Style::new().red().bold());
        }
        Some(Resent::Done(Ok(replay))) => {
            let time = latency(Some(replay.latency));
            let (outcome, style) = match &replay.failure {
                None => (format!("OK in {time}"), Style::new().green().bold()),
                Some((_, message)) => (format!("{message} in {time}"), Style::new().red().bold()),
            };
            push(&mut lines, &outcome, width, style);
            push_exchange(&mut lines, &replay.request, replay.response.as_ref(), width);
        }
    }
    let hidden = lines.len().saturating_sub(inner.height.into());
    failures.scroll = failures.scroll.min(hidden);
    let visible: Vec<_> = lines.into_iter().skip(failures.scroll).collect();
    frame.render_widget(Paragraph::new(visible).block(block), detail_area);
}

fn push_exchange(
    lines: &mut Vec<Line>,
    request: &RequestSample,
    response: Option<&ResponseSample>,
    width: usize,
) {
    lines.push(Line::default());
    let target = format!("{} {}", request.method, request.url);
    push(lines, &target, width, Style::new().bold());
    push_message(lines, &request.headers, &request.body, width);
    lines.push(Line::default());
    match response {
        Some(response) => {
            let status = format!("Status {}", response.status);
            push(lines, &status, width, Style::new().bold());
            push_message(lines, &response.headers, &response.body, width);
        }
        None => push(lines, "No response", width, Style::new().bold()),
    }
}

fn push_message(
    lines: &mut Vec<Line>,
    headers: &[(String, String)],
    body: &BodySample,
    width: usize,
) {
    for (name, value) in headers {
        push(
            lines,
            &format!("{name}: {value}"),
            width,
            Style::new().dark_gray(),
        );
    }
    push(lines, body.as_str(), width, Style::new());
    if body.is_truncated() {
        let note = format!("(cut off, {} bytes in total)", body.full_len());
        push(lines, &note, width, Style::new().dark_gray());
    }
}

fn push(lines: &mut Vec<Line>, text: &str, width: usize, style: Style) {
    let wrapped = wrap(text, width);
    lines.extend(wrapped.into_iter().map(|line| Line::styled(line, style)));
}

fn boxed(title: &str) -> Block<'static> {
    Block::bordered()
        .border_style(Style::new().dark_gray())
        .title(Span::from(format!(" {title} ")).bold().white())
}

fn entry(name: &str, value: String) -> Line<'static> {
    Line::from(format!(" {name:<10} {value}"))
}

/// Names come from files and must not break the layout.
fn one_line(text: &str) -> String {
    wrap(text, usize::MAX).join(" ")
}

fn rate(requests: u64, elapsed: Duration) -> f64 {
    if elapsed.is_zero() {
        0.0
    } else {
        requests as f64 / elapsed.as_secs_f64()
    }
}

fn kind_name(kind: ErrorKind) -> &'static str {
    match kind {
        ErrorKind::Timeout => "Timeout",
        ErrorKind::Connect => "Connect",
        ErrorKind::Tls => "TLS",
        ErrorKind::Protocol => "Protocol",
        ErrorKind::HttpStatus => "Status",
        ErrorKind::Assertion => "Assertion",
    }
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;

    use brunt_engine::{LoadConfig, LoadResult, Replay, StepResult};
    use brunt_stats::{FailureSample, FailureSamples};
    use insta::assert_snapshot;
    use ratatui::Terminal;
    use ratatui::backend::TestBackend;
    use ratatui::crossterm::event::KeyCode;

    use super::*;
    use crate::app::Action;

    fn app(model: LoadModel) -> App {
        let config = LoadConfig {
            warmup: Duration::from_secs(5),
            ..LoadConfig::new(model, Duration::from_secs(30))
        };
        App::new("checkout (staging)".into(), &config, true)
    }

    fn screen(app: &mut App, width: u16, height: u16) -> String {
        let mut terminal = Terminal::new(TestBackend::new(width, height)).unwrap();
        terminal.draw(|frame| draw(frame, app)).unwrap();
        terminal.backend().to_string()
    }

    fn press(app: &mut App, key: KeyCode) -> Action {
        app.on_key(key.into())
    }

    fn failure(at: u64, step: usize, kind: ErrorKind, message: &str) -> FailureSample {
        let answered = matches!(kind, ErrorKind::HttpStatus | ErrorKind::Assertion);
        FailureSample {
            at: Duration::from_millis(at),
            step,
            kind,
            message: message.into(),
            request: RequestSample {
                method: "POST".into(),
                url: "http://localhost:3000/orders".into(),
                headers: vec![("content-type".into(), "application/json".into())],
                body: BodySample::new(br#"{"items":[1,2,3],"coupon":"SPRING"}"#),
            },
            response: answered.then(|| ResponseSample {
                status: 503,
                headers: vec![("retry-after".into(), "1".into())],
                body: BodySample::new(b"{\n  \"error\": \"no stock\x1b[2J\"\n}"),
            }),
        }
    }

    /// A test in its 12th second, during which latencies went up and down.
    fn result(seconds: u64) -> LoadResult {
        let mut list = Stats::default();
        let mut order = Stats::default();
        for second in 0..seconds {
            for request in 0..100 {
                let latency = 20 + request / 5 + 15 * (second % 6);
                list.record_success(Duration::from_millis(latency));
                order.record_success(Duration::from_millis(latency * 2));
            }
        }
        let mut failures = FailureSamples::new(10);
        if seconds > 1 {
            for kind in [
                ErrorKind::HttpStatus,
                ErrorKind::HttpStatus,
                ErrorKind::Timeout,
            ] {
                order.record_failure(kind);
            }
            failures.push(failure(4_200, 1, ErrorKind::HttpStatus, "HTTP 503"));
            failures.push(failure(7_900, 1, ErrorKind::HttpStatus, "HTTP 503"));
            let timeout = "no complete response within 30s";
            failures.push(failure(11_100, 1, ErrorKind::Timeout, timeout));
        }
        LoadResult {
            elapsed: Duration::from_secs(seconds),
            steps: vec![
                StepResult {
                    name: "List products".into(),
                    source: Some("products.yml".into()),
                    stats: list,
                },
                StepResult {
                    name: "Create order".into(),
                    source: Some("order.yml".into()),
                    stats: order,
                },
            ],
            failures,
            client_bottleneck: None,
            warnings: Vec::new(),
        }
    }

    fn running() -> App {
        let mut app = app(LoadModel::FixedConcurrency { vus: 20 });
        for second in 1..=12 {
            app.update(Phase::Measuring, 20, result(second));
        }
        app
    }

    #[test]
    fn dashboard() {
        assert_snapshot!(screen(&mut running(), 80, 28));
    }

    #[test]
    fn dashboard_during_setup_and_with_warnings() {
        let mut app = app(LoadModel::FixedRate {
            rps: 200,
            max_vus: 1,
        });
        assert_snapshot!("setup", screen(&mut app, 80, 20));

        let mut late = result(30);
        late.client_bottleneck = Some("the load generator could not keep up".into());
        late.warnings = vec!["the target rate was not reached".into()];
        app.update(Phase::Finished, 1, late);
        assert_snapshot!("warnings", screen(&mut app, 80, 24));
    }

    #[test]
    fn failure_inspector() {
        let mut app = running();
        assert_eq!(press(&mut app, KeyCode::Enter), Action::None);
        // New failures must not move the selection.
        press(&mut app, KeyCode::Down);
        app.update(Phase::Measuring, 20, result(13));
        assert_snapshot!("failure", screen(&mut app, 80, 24));

        let source = PathBuf::from("order.yml");
        assert_eq!(press(&mut app, KeyCode::Char('e')), Action::Edit(source));
        assert!(screen(&mut app, 80, 24).contains("Sending..."));
        let sample = failure(0, 1, ErrorKind::HttpStatus, "");
        app.show_resent(Ok(Replay {
            latency: Duration::from_millis(42),
            failure: None,
            request: sample.request,
            response: sample.response.map(|response| ResponseSample {
                status: 201,
                ..response
            }),
        }));
        assert_snapshot!("resent", screen(&mut app, 80, 24));

        press(&mut app, KeyCode::Esc);
        assert!(screen(&mut app, 80, 24).contains("HTTP 503"));
        press(&mut app, KeyCode::Esc);
        assert!(app.inspector.is_none());
    }

    #[test]
    fn details_scroll_to_their_end_only() {
        let mut app = running();
        press(&mut app, KeyCode::Enter);
        press(&mut app, KeyCode::Down);
        for _ in 0..100 {
            press(&mut app, KeyCode::PageDown);
        }
        assert!(screen(&mut app, 60, 12).contains("no stock"));
        press(&mut app, KeyCode::PageUp);
        assert!(screen(&mut app, 60, 12).contains("HTTP 503"));
    }

    #[test]
    fn keys_change_the_users_only_while_the_test_runs() {
        let mut app = running();
        assert_eq!(press(&mut app, KeyCode::Char('+')), Action::SetVus(22));
        assert_eq!(press(&mut app, KeyCode::Char('-')), Action::SetVus(18));
        app.update(Phase::Measuring, 1, result(12));
        assert_eq!(press(&mut app, KeyCode::Char('=')), Action::SetVus(2));
        assert_eq!(press(&mut app, KeyCode::Char('-')), Action::None);
        app.update(Phase::Finished, 5, result(12));
        assert_eq!(press(&mut app, KeyCode::Char('+')), Action::None);
        assert_eq!(press(&mut app, KeyCode::Char('q')), Action::Quit);
    }

    #[test]
    fn requests_without_a_file_cannot_be_edited() {
        let mut app = running();
        let mut from_url = result(12);
        for step in &mut from_url.steps {
            step.source = None;
        }
        app.update(Phase::Measuring, 20, from_url);
        press(&mut app, KeyCode::Enter);
        assert_eq!(press(&mut app, KeyCode::Char('e')), Action::None);
        let shown = screen(&mut app, 100, 24);
        assert!(shown.contains("Only requests from a file") && !shown.contains("resend"));
    }

    #[test]
    fn draws_on_tiny_terminals() {
        let mut app = running();
        for (width, height) in [(1, 1), (10, 3), (30, 8), (200, 5)] {
            screen(&mut app, width, height);
        }
        press(&mut app, KeyCode::Enter);
        for (width, height) in [(1, 1), (10, 3), (30, 8), (200, 5)] {
            screen(&mut app, width, height);
        }
    }
}
