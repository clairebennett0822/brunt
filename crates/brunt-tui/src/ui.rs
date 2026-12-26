use std::iter;
use std::time::Duration;

use brunt_engine::{LoadModel, Phase};
use brunt_stats::{BodySample, ErrorKind, FailureSample, RequestSample, ResponseSample, Stats};
use ratatui::Frame;
use ratatui::layout::{Constraint, Layout, Margin, Rect};
use ratatui::style::{Color, Modifier, Style, Stylize};
use ratatui::symbols::{Marker, line};
use ratatui::text::{Line, Span, Text};
use ratatui::widgets::{
    Axis, Block, BorderType, Borders, Chart, Dataset, GraphType, LineGauge, List, ListState,
    Paragraph, Row, Table, Wrap,
};

use crate::Verdict;
use crate::app::{App, Failures, Resent};
use crate::history::{History, Point};
use crate::plot::{Bar, Distribution, axis_end, draw_bars};
use crate::text::{axis_latency, axis_number, latency, one_line, shorten, wrap};

// The terminal's own colors fit its background, except for black, white, and
// the grays, which disappear on some. So text is either faint or has no color.
const OK: Color = Color::Green;
const FAILED: Color = Color::Red;
const P50: Color = Color::Cyan;
const P99: Color = Color::Magenta;
const BUSY: Color = Color::Yellow;
const FAINT: Style = Style::new().add_modifier(Modifier::DIM);

/// Columns next to the charts over time. The same for all, so that they line up.
const AXIS_WIDTH: u16 = 7;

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
        Phase::Setup => ("Setting up".to_owned(), BUSY),
        Phase::Warmup => (format!("Warming up for {}", seconds(app.warmup)), BUSY),
        Phase::Measuring => (format!("Measuring {time}"), OK),
        Phase::Finishing => ("Waiting for the last responses".to_owned(), BUSY),
        Phase::Finished | Phase::Aborted => (format!("Finished {time}"), OK),
    };
    let progress = LineGauge::default()
        .label(label.fg(color))
        .line_set(line::THICK)
        .ratio(share.clamp(0.0, 1.0))
        .filled_style(color)
        .unfilled_style(FAINT);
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
            keys.push(("↑/↓", "failure"));
            if failures.alike().len() > 1 {
                keys.push(("←/→", "sample"));
            }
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
        let key_style = match key {
            // The one thing to do when requests fail.
            "Enter" | "e" => Style::new().fg(FAILED).bold(),
            _ => Style::new().bold(),
        };
        spans.push(Span::styled(format!(" [{key}]"), key_style));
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
        .map(|warning| Line::from(format!("Warning: {warning}")).fg(BUSY))
        .collect();
    // Two lines each are enough for most warnings on a common terminal.
    let warning_lines = u16::try_from(warnings.len() * 2).unwrap_or(u16::MAX);
    let steps = u16::try_from(app.result.steps.len()).unwrap_or(u16::MAX);
    let [numbers, charts, step_table, warning_area] = Layout::vertical([
        Constraint::Length(6),
        Constraint::Min(6),
        Constraint::Length(steps.saturating_add(3).min(area.height / 3)),
        Constraint::Length(warning_lines.min(area.height / 4)),
    ])
    .areas(area);
    draw_numbers(frame, numbers, app);
    draw_charts(frame, charts, app);
    draw_steps(frame, step_table, app);
    frame.render_widget(
        Paragraph::new(warnings).wrap(Wrap { trim: true }),
        warning_area,
    );
}

fn draw_numbers(frame: &mut Frame, area: Rect, app: &App) {
    let widths = match (app.verdicts.is_empty(), area.width) {
        (true, _) => [28, 36, 36, 0].map(Constraint::Percentage),
        (false, 110..) => [20, 20, 20, 40].map(Constraint::Percentage),
        // Rules can be cut off, but a number without its end would be wrong.
        (false, _) => [
            Constraint::Length(19),
            Constraint::Length(17),
            Constraint::Length(20),
            Constraint::Fill(1),
        ],
    };
    let [throughput, latencies, failures, verdicts] = Layout::horizontal(widths).areas(area);
    let counts = app.summary.counts();
    let total = counts.ok + counts.failed;

    let now = app.history.points().last();
    let now = now.map_or("-".into(), |point| format!("{:.0}/s", point.rps()));
    let average = format!("{:.0}/s", rate(total, app.result.elapsed));
    let rows = [
        ("Now", now, Style::new()),
        ("Average", average, Style::new()),
        ("OK", counts.ok.to_string(), Style::new()),
        (
            "Failed",
            counts.failed.to_string(),
            failed_style(counts.failed),
        ),
    ];
    draw_entries(frame, throughput, boxed("Requests"), rows);

    let percentile = |percentile| latency(app.summary.percentile(percentile));
    let rows = [
        ("p50", percentile(50.0), P50.into()),
        ("p95", percentile(95.0), Style::new()),
        ("p99", percentile(99.0), P99.into()),
        ("Max", latency(app.summary.max()), Style::new()),
    ];
    draw_entries(frame, latencies, boxed("Latency"), rows);

    let share = 100.0 * counts.failed as f64 / total.max(1) as f64;
    let block = boxed(&format!("Failures {share:.1}%"));
    if counts.failed == 0 {
        frame.render_widget(Paragraph::new(" None".fg(OK)).block(block), failures);
    } else {
        let mut errors: Vec<_> = app.summary.errors().collect();
        errors.sort_by_key(|(_, count)| std::cmp::Reverse(*count));
        let rows = errors
            .into_iter()
            .map(|(kind, count)| (kind_name(kind), count.to_string(), FAILED.into()));
        draw_entries(frame, failures, block, rows);
    }

    if !app.verdicts.is_empty() {
        draw_verdicts(frame, verdicts, &app.verdicts, app.is_running());
    }
}

/// Draws names on the left and their values on the right of a box.
fn draw_entries(
    frame: &mut Frame,
    area: Rect,
    block: Block,
    entries: impl IntoIterator<Item = (&'static str, String, Style)>,
) {
    let width = usize::from(block.inner(area).width);
    let lines = entries.into_iter().map(|(name, value, style)| {
        let space = width.saturating_sub(name.len() + 3);
        Line::styled(format!(" {name} {value:>space$} "), style)
    });
    frame.render_widget(Paragraph::new(Text::from_iter(lines)).block(block), area);
}

fn draw_verdicts(frame: &mut Frame, area: Rect, verdicts: &[Verdict], running: bool) {
    let block = boxed("Thresholds");
    let inner = block.inner(area);
    let mut verdicts: Vec<_> = verdicts
        .iter()
        .map(|verdict| (verdict, verdict.passed.or((!running).then_some(false))))
        .collect();
    // Failures come first, because there may be too many rules to show them all.
    verdicts.sort_by_key(|(_, passed)| *passed != Some(false));

    let width = usize::from(inner.width).saturating_sub(" PASS  ".len());
    let detailed = verdicts
        .iter()
        .all(|(verdict, passed)| passed.is_none() || Span::raw(&verdict.details).width() <= width);
    let mut lines: Vec<_> = verdicts
        .into_iter()
        .map(|(verdict, passed)| {
            let (label, style) = match passed {
                Some(true) => (" PASS ", Style::new().fg(OK).bold()),
                Some(false) => (" FAIL ", Style::new().fg(FAILED).bold()),
                None => (" WAIT ", FAINT),
            };
            let text = if detailed && passed.is_some() {
                &verdict.details
            } else {
                &verdict.rule
            };
            Line::from(vec![
                Span::styled(label, style),
                shorten(text, width).into(),
            ])
        })
        .collect();
    let rows = usize::from(inner.height);
    if lines.len() > rows {
        let shown = rows.saturating_sub(1);
        let hidden = lines.len() - shown;
        lines.truncate(shown);
        lines.push(Line::styled(format!(" and {hidden} more"), FAINT));
    }
    frame.render_widget(Paragraph::new(lines).block(block), area);
}

/// Leaves out charts that would be too small to read.
fn draw_charts(frame: &mut Frame, area: Rect, app: &App) {
    let [over_time, distribution] = if area.width < 70 {
        [area, Rect::ZERO]
    } else {
        Layout::horizontal([Constraint::Fill(3), Constraint::Fill(2)]).areas(area)
    };
    let [throughput, latencies] = if area.height < 14 {
        [Rect::ZERO, over_time]
    } else {
        Layout::vertical([Constraint::Fill(2), Constraint::Fill(3)]).areas(over_time)
    };
    draw_throughput(frame, throughput, &app.history);
    draw_latencies(frame, latencies, &app.history);
    draw_distribution(frame, distribution, &app.summary);
}

fn draw_throughput(frame: &mut Frame, area: Rect, history: &History) {
    if area.is_empty() {
        return;
    }
    let block = boxed("Requests per second").title_top(legend([("OK", OK), ("failed", FAILED)]));
    let inner = block.inner(area);
    frame.render_widget(block, area);
    let [labels, axis, bars] = Layout::horizontal([
        Constraint::Length(AXIS_WIDTH),
        Constraint::Length(1),
        Constraint::Fill(1),
    ])
    .areas(inner);

    let highest = history.points().iter().map(Point::rps).fold(0.0, f64::max);
    let highest = axis_end(highest);
    let bottom = usize::from(labels.height).saturating_sub(1);
    let lines = iter::once(axis_number(highest))
        .chain(iter::repeat_n(String::new(), bottom.saturating_sub(1)))
        .chain(iter::once("0".to_owned()));
    let lines = Text::from_iter(lines.map(Line::from));
    frame.render_widget(Paragraph::new(lines).right_aligned(), labels);
    let line = Block::new().borders(Borders::LEFT).border_style(FAINT);
    frame.render_widget(line, axis);

    let [start, end] = history.window();
    let step = (end - start) / f64::from(bars.width);
    let columns = (0..bars.width).map(|column| {
        let time = start + (f64::from(column) + 0.5) * step;
        let [ok, failed] = history.rates_at(time).unwrap_or_default();
        Bar {
            parts: [(ok / highest, OK.into()), (failed / highest, FAILED.into())],
        }
    });
    draw_bars(frame.buffer_mut(), bars, columns);
}

fn draw_latencies(frame: &mut Frame, area: Rect, history: &History) {
    let [start, end] = history.window();
    let series = |value: fn(&Point) -> Option<Duration>| -> Vec<(f64, f64)> {
        let millis = |point| value(point).map(|value| value.as_secs_f64() * 1000.0);
        let mut points: Vec<_> = history
            .points()
            .iter()
            .filter_map(|point| Some((point.at.as_secs_f64(), millis(point)?)))
            .collect();
        // The first point is also about the time before it.
        if let Some(&(_, first)) = points.first() {
            points.insert(0, (start, first));
        }
        points
    };
    let (p50, p99) = (series(|point| point.p50), series(|point| point.p99));
    let highest = axis_end(p99.iter().map(|(_, millis)| *millis).fold(0.0, f64::max));

    let line = |color: Color, data| {
        Dataset::default()
            .marker(Marker::Braille)
            .graph_type(GraphType::Line)
            .style(color)
            .data(data)
    };
    let label = |millis| format!("{:>1$}", axis_latency(millis), usize::from(AXIS_WIDTH));
    let mut labels = vec![
        format!("{:>1$}", 0, usize::from(AXIS_WIDTH)),
        label(highest / 2.0),
        label(highest),
    ];
    // Without the box and the other axis, there must be a row for each label.
    if area.height < 7 {
        labels.remove(1);
    }
    let chart = Chart::new(vec![line(P50, &p50), line(P99, &p99)])
        .block(boxed("Latency by second").title_top(legend([("p50", P50), ("p99", P99)])))
        .x_axis(
            Axis::default()
                .bounds([start, end])
                .labels([format!("{start:.0}s"), format!("{end:.0}s")])
                .style(FAINT),
        )
        .y_axis(
            Axis::default()
                .bounds([0.0, highest])
                .labels(labels)
                .style(FAINT),
        );
    frame.render_widget(chart, area);
}

/// Colors show where p50 and p99 are.
fn draw_distribution(frame: &mut Frame, area: Rect, stats: &Stats) {
    if area.is_empty() {
        return;
    }
    let block = boxed("Latency distribution").title_top(legend([("p50", P50), ("p99", P99)]));
    let inner = block.inner(area);
    frame.render_widget(block, area);
    let [bars, labels] =
        Layout::vertical([Constraint::Fill(1), Constraint::Length(1)]).areas(inner);
    let Some(distribution) = Distribution::new(stats, bars.width.into()) else {
        return;
    };

    let highest = distribution.counts.iter().max().copied().unwrap_or(1) as f64;
    let percentile = |percentile| {
        let latency = stats.percentile(percentile).unwrap_or_default();
        latency.as_secs_f64()
    };
    let (p50, p99) = (percentile(50.0), percentile(99.0));
    let columns = distribution
        .counts
        .iter()
        .enumerate()
        .map(|(index, count)| {
            let share = (index as f64 + 0.5) / f64::from(bars.width);
            let style = match distribution.latency_at(share) {
                latency if latency <= p50 => Style::new().fg(P50),
                latency if latency <= p99 => Style::new().fg(P50).dim(),
                _ => Style::new().fg(P99),
            };
            Bar {
                parts: [(*count as f64 / highest, style), (0.0, style)],
            }
        });
    draw_bars(frame.buffer_mut(), bars, columns);

    let [left, middle, right] = Layout::horizontal([Constraint::Fill(1); 3]).areas(labels);
    let label = |share| {
        latency(Some(Duration::from_secs_f64(
            distribution.latency_at(share),
        )))
    };
    frame.render_widget(Line::from(label(0.0)), left);
    frame.render_widget(Line::from(label(0.5)).centered(), middle);
    frame.render_widget(Line::from(label(1.0)).right_aligned(), right);
}

fn draw_steps(frame: &mut Frame, area: Rect, app: &App) {
    let right = |text: String| Line::from(text).right_aligned();
    let row = |name: &str, stats: &Stats| {
        let counts = stats.counts();
        let rate = rate(counts.ok + counts.failed, app.result.elapsed);
        Row::new(vec![
            Line::from(format!(" {}", one_line(name))),
            right(format!("{rate:.0}")),
            right(latency(stats.percentile(50.0))).fg(P50),
            right(latency(stats.percentile(95.0))),
            right(latency(stats.percentile(99.0))).fg(P99),
            right(format!("{} ", counts.failed)).style(failed_style(counts.failed)),
        ])
    };
    let titles = ["requests/s", "p50", "p95", "p99", "failed "];
    let header = iter::once(Line::from(" name"))
        .chain(titles.into_iter().map(|title| right(title.to_owned())));
    let widths = [
        Constraint::Fill(1),
        Constraint::Length(10),
        Constraint::Length(9),
        Constraint::Length(9),
        Constraint::Length(9),
        Constraint::Length(9),
    ];
    let steps = &app.result.steps;
    let table = Table::new(
        steps.iter().map(|step| row(&step.name, &step.stats)),
        widths,
    )
    .header(Row::new(header).style(FAINT))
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

    let count: usize = failures.groups.iter().map(Vec::len).sum();
    let block = boxed(&format!("{count} most recent failures"));
    let marker = "▌";
    let width = usize::from(block.inner(list_area).width).saturating_sub(1);
    let items = failures.groups.iter().map(|group| {
        let sample = &group[0];
        let step = step_names.get(sample.step).copied().unwrap_or_default();
        let count = format!("{}x ", group.len());
        let title = format!("{} {step}", outcome(sample));
        Text::from(vec![
            Line::from(vec![
                count.clone().fg(FAILED),
                shorten(&title, width.saturating_sub(count.len())).into(),
            ]),
            Line::styled(shorten(reason(sample), width), FAINT),
        ])
    });
    let list = List::new(items)
        .block(block)
        .highlight_symbol(marker)
        .repeat_highlight_symbol(true)
        .highlight_style(Modifier::BOLD);
    let mut state = ListState::default().with_selected(Some(failures.group));
    frame.render_stateful_widget(list, list_area, &mut state);

    let title = match failures.resent {
        None => format!(
            "{} of {}, after {:.1}s",
            failures.sample + 1,
            failures.alike().len(),
            failures.selected().at.as_secs_f64()
        ),
        Some(_) => "Resent".to_owned(),
    };
    let mut block = boxed(&title);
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
                Style::new().fg(FAILED).bold(),
            );
            push_exchange(&mut lines, &sample.request, sample.response.as_ref(), width);
            if !can_edit {
                lines.push(Line::default());
                let hint = "Only requests from a file can be edited and sent again.";
                push(&mut lines, hint, width, FAINT);
            }
        }
        Some(Resent::Sending) => push(&mut lines, "Sending...", width, BUSY.into()),
        Some(Resent::Done(Err(message))) => {
            push(&mut lines, message, width, Style::new().fg(FAILED).bold());
        }
        Some(Resent::Done(Ok(replay))) => {
            let time = latency(Some(replay.latency));
            let (outcome, color) = match &replay.failure {
                None => (format!("OK in {time}"), OK),
                Some((_, message)) => (format!("{message} in {time}"), FAILED),
            };
            push(&mut lines, &outcome, width, Style::new().fg(color).bold());
            push_exchange(&mut lines, &replay.request, replay.response.as_ref(), width);
        }
    }
    let hidden = lines.len().saturating_sub(inner.height.into());
    failures.scroll = failures.scroll.min(hidden);
    if hidden > 0 {
        let hint = match hidden - failures.scroll {
            0 => " [PgUp] ".to_owned(),
            below => format!(" [PgUp/PgDn] {below} more lines "),
        };
        block = block.title_bottom(Line::from(hint.not_dim()).right_aligned());
    }
    let visible: Vec<_> = lines.into_iter().skip(failures.scroll).collect();
    frame.render_widget(Paragraph::new(visible).block(block), detail_area);
}

/// The status, or what went wrong if there was no response.
fn outcome(sample: &FailureSample) -> String {
    match &sample.response {
        Some(response) => response.status.to_string(),
        None => kind_name(sample.kind).to_owned(),
    }
}

/// The message without what goes without saying in a list of failures.
fn reason(sample: &FailureSample) -> &str {
    let message = &sample.message;
    message
        .strip_prefix("assertion failed: ")
        .unwrap_or(message)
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
            let style = match response.status {
                200..=299 => Style::new().fg(OK),
                400.. => Style::new().fg(FAILED),
                _ => Style::new(),
            };
            push(lines, &status, width, style.bold());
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
        push(lines, &format!("{name}: {value}"), width, FAINT);
    }
    push(lines, body.as_str(), width, Style::new());
    if body.is_truncated() {
        let note = format!("(cut off, {} bytes in total)", body.full_len());
        push(lines, &note, width, FAINT);
    }
}

fn push(lines: &mut Vec<Line>, text: &str, width: usize, style: Style) {
    let wrapped = wrap(text, width);
    lines.extend(wrapped.into_iter().map(|line| Line::styled(line, style)));
}

fn boxed(title: &str) -> Block<'static> {
    Block::bordered()
        .border_type(BorderType::Rounded)
        .border_style(FAINT)
        .title_top(Line::from(format!(" {title} ").bold().not_dim()))
}

/// Explains the colors of a chart in the top right corner of its box.
fn legend(entries: [(&'static str, Color); 2]) -> Line<'static> {
    let names = entries.map(|(name, color)| format!(" {name}").fg(color).not_dim());
    let mut line = Line::from_iter(names);
    line.push_span(" ");
    line.right_aligned()
}

fn failed_style(failed: u64) -> Style {
    if failed > 0 {
        Style::new().fg(FAILED)
    } else {
        Style::new()
    }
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

    fn verdict(rule: &str, details: &str, passed: impl Into<Option<bool>>) -> Verdict {
        Verdict {
            rule: rule.into(),
            details: details.into(),
            passed: passed.into(),
        }
    }

    fn verdicts() -> Vec<Verdict> {
        vec![
            verdict("p99 > 300ms", "p99 is 224ms (fail if > 300ms)", true),
            verdict("failed > 2", "failed is 3 (fail if > 2)", false),
        ]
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
            app.update(Phase::Measuring, 20, result(second), verdicts());
        }
        app
    }

    #[test]
    fn dashboard() {
        assert_snapshot!(screen(&mut running(), 80, 28));
        assert_snapshot!("dashboard_wide", screen(&mut running(), 120, 34));
    }

    #[test]
    fn small_dashboards_have_fewer_charts() {
        let charts = |width, height| {
            let shown = screen(&mut running(), width, height);
            ["per second", "by second", "distribution"].map(|title| shown.contains(title))
        };
        assert_eq!(charts(80, 28), [true, true, true]);
        assert_eq!(charts(80, 24), [false, true, true]);
        assert_eq!(charts(69, 28), [true, true, false]);
    }

    #[test]
    fn numbers_are_never_cut_off() {
        for width in [60, 80, 109, 110, 200] {
            let shown = screen(&mut running(), width, 24);
            for number in ["200/s", "2400", "89.0 ms", "224 ms"] {
                assert!(
                    shown.contains(&format!("{number} │")),
                    "{number} at {width}"
                );
            }
        }
    }

    #[test]
    fn failed_thresholds_are_shown_first() {
        let mut app = running();
        let details = "too long for the box, so that it shows the rules";
        let mut many: Vec<_> = (1..=5)
            .map(|limit| verdict(&format!("max > {limit}s"), details, limit != 5))
            .collect();
        many.push(verdict("p99 > 1s", details, None));
        app.update(Phase::Measuring, 20, result(12), many.clone());
        let shown = screen(&mut app, 80, 24);
        assert!(shown.contains("FAIL max > 5s") && shown.contains("and 3 more"));
        assert!(!shown.contains("p99 > 1s"));

        // Nothing to compare with by the end of the test.
        app.update(Phase::Finished, 20, result(30), many);
        assert!(screen(&mut app, 80, 24).contains("FAIL p99 > 1s"));
    }

    /// Black, white, and the grays disappear on the background of some terminals.
    #[test]
    fn everything_is_visible_on_dark_and_light_terminals() {
        let mut inspector = running();
        press(&mut inspector, KeyCode::Enter);
        let mut setup = app(LoadModel::FixedConcurrency { vus: 1 });
        for app in [&mut running(), &mut inspector, &mut setup] {
            let mut terminal = Terminal::new(TestBackend::new(120, 34)).unwrap();
            let drawn = terminal.draw(|frame| draw(frame, app)).unwrap();
            for cell in drawn.buffer.content() {
                for color in [cell.fg, cell.bg] {
                    assert!(
                        !matches!(
                            color,
                            Color::Black | Color::White | Color::Gray | Color::DarkGray
                        ),
                        "{cell:?}"
                    );
                }
            }
        }
    }

    #[test]
    fn dashboard_during_setup_and_with_warnings() {
        let mut app = app(LoadModel::FixedRate {
            rps: 200,
            max_vus: 1,
        });
        let waiting = vec![verdict("p99 > 300ms", "", None)];
        app.update(Phase::Setup, 1, result(0), waiting);
        assert_snapshot!("setup", screen(&mut app, 80, 20));

        let mut late = result(30);
        late.client_bottleneck = Some("the load generator could not keep up".into());
        late.warnings = vec!["the target rate was not reached".into()];
        app.update(Phase::Finished, 1, late, Vec::new());
        assert_snapshot!("warnings", screen(&mut app, 80, 24));
    }

    #[test]
    fn failure_inspector() {
        let mut app = running();
        assert_eq!(press(&mut app, KeyCode::Enter), Action::None);
        // New failures must not move the selection.
        press(&mut app, KeyCode::Right);
        app.update(Phase::Measuring, 20, result(13), Vec::new());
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
    fn failures_are_grouped_by_reason() {
        let mut app = running();
        press(&mut app, KeyCode::Enter);
        let mut selected = |key| {
            press(&mut app, key);
            let failures = app.inspector.as_ref().unwrap();
            let sample = failures.selected();
            (failures.group, sample.kind, sample.at.as_millis())
        };
        // The most frequent reason, and in it the newest failure.
        assert_eq!(selected(KeyCode::Up), (0, ErrorKind::HttpStatus, 7_900));
        assert_eq!(selected(KeyCode::Right), (0, ErrorKind::HttpStatus, 4_200));
        assert_eq!(selected(KeyCode::Right), (0, ErrorKind::HttpStatus, 4_200));
        assert_eq!(selected(KeyCode::Down), (1, ErrorKind::Timeout, 11_100));
        assert_eq!(selected(KeyCode::Down), (1, ErrorKind::Timeout, 11_100));
        assert_eq!(selected(KeyCode::Up), (0, ErrorKind::HttpStatus, 7_900));
        assert_eq!(selected(KeyCode::Left), (0, ErrorKind::HttpStatus, 7_900));
    }

    #[test]
    fn details_scroll_to_their_end_only() {
        let mut app = running();
        press(&mut app, KeyCode::Enter);
        assert!(screen(&mut app, 60, 12).contains("more lines"));
        for _ in 0..100 {
            press(&mut app, KeyCode::PageDown);
        }
        let end = screen(&mut app, 60, 12);
        assert!(end.contains("no stock") && !end.contains("more lines"));
        press(&mut app, KeyCode::PageUp);
        assert!(screen(&mut app, 60, 12).contains("HTTP 503"));
    }

    #[test]
    fn keys_change_the_users_only_while_the_test_runs() {
        let mut app = running();
        assert_eq!(press(&mut app, KeyCode::Char('+')), Action::SetVus(22));
        assert_eq!(press(&mut app, KeyCode::Char('-')), Action::SetVus(18));
        app.update(Phase::Measuring, 1, result(12), Vec::new());
        assert_eq!(press(&mut app, KeyCode::Char('=')), Action::SetVus(2));
        assert_eq!(press(&mut app, KeyCode::Char('-')), Action::None);
        app.update(Phase::Finished, 5, result(12), Vec::new());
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
        app.update(Phase::Measuring, 20, from_url, Vec::new());
        press(&mut app, KeyCode::Enter);
        assert_eq!(press(&mut app, KeyCode::Char('e')), Action::None);
        let shown = screen(&mut app, 100, 24);
        assert!(shown.contains("Only requests from a file") && !shown.contains("resend"));
    }

    #[test]
    fn draws_on_tiny_terminals() {
        const SIZES: [(u16, u16); 7] = [
            (1, 1),
            (10, 3),
            (30, 6),
            (30, 8),
            (200, 5),
            (75, 20),
            (20, 80),
        ];
        let mut app = running();
        for (width, height) in SIZES {
            screen(&mut app, width, height);
        }
        press(&mut app, KeyCode::Enter);
        for (width, height) in SIZES {
            screen(&mut app, width, height);
        }
    }
}
