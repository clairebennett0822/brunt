use brunt_stats::Stats;
use ratatui::buffer::Buffer;
use ratatui::layout::Rect;
use ratatui::style::Style;

/// Blocks that fill a cell from the bottom, from nothing to all eight eighths.
const LEVELS: [&str; 9] = [" ", "▁", "▂", "▃", "▄", "▅", "▆", "▇", "█"];

/// Smallest ratio between the highest and the lowest latency of a
/// [`Distribution`]. Narrower ranges would show the resolution of the
/// measurements instead of the latencies.
const MIN_RATIO: f64 = 1.5;

/// A bar with two parts on top of each other.
pub(crate) struct Bar {
    /// Shares of the full height with their style, from bottom to top.
    pub parts: [(f64, Style); 2],
}

/// Draws one bar per column, as long as there are bars.
pub(crate) fn draw_bars(buf: &mut Buffer, area: Rect, bars: impl Iterator<Item = Bar>) {
    for (x, bar) in (area.left()..area.right()).zip(bars) {
        let [(lower, lower_style), (upper, upper_style)] = bar.parts;
        let eighths = |share: f64| {
            let exact = share * f64::from(area.height) * 8.0;
            // Even the smallest part must be visible.
            if exact > 0.0 {
                exact.round().max(1.0) as usize
            } else {
                0
            }
        };
        let lower_end = eighths(lower);
        let end = lower_end + eighths(upper);
        for (row, y) in (area.top()..area.bottom()).rev().enumerate() {
            let filled = |end: usize| end.saturating_sub(row * 8).min(8);
            let (lower, all) = (filled(lower_end), filled(end));
            let (level, style) = if lower == all {
                (all, lower_style)
            } else if lower > 0 && all == 8 {
                let style = Style {
                    bg: upper_style.fg,
                    ..lower_style
                };
                (lower, style)
            } else if lower * 2 >= all {
                // A cell has only two colors, and one is for the empty rest. So
                // only the larger part is visible if both parts end in this cell.
                (all, lower_style)
            } else {
                (all, upper_style)
            };
            if level > 0 {
                buf[(x, y)].set_symbol(LEVELS[level]).set_style(style);
            }
        }
    }
}

/// Rounds up to a number that is easy to read and a bit above `highest`.
pub(crate) fn axis_end(highest: f64) -> f64 {
    if highest <= 0.0 {
        return 1.0;
    }
    let least = highest * 1.05;
    let unit = 10_f64.powf(least.log10().floor());
    let factor = [1.0, 1.2, 1.5, 2.0, 2.5, 3.0, 4.0, 5.0, 6.0, 8.0]
        .into_iter()
        .find(|factor| factor * unit >= least);
    factor.unwrap_or(10.0) * unit
}

/// How many requests had which latency.
pub(crate) struct Distribution {
    /// Limits of all ranges in seconds.
    low: f64,
    high: f64,
    /// Requests in each range.
    pub counts: Vec<u64>,
}

impl Distribution {
    /// Counts the successful requests, or returns `None` if there are none.
    ///
    /// Each range is longer than the last by the same factor. Otherwise, a
    /// single slow request could squeeze all others into one range.
    pub fn new(stats: &Stats, ranges: usize) -> Option<Self> {
        // Zero has no logarithm.
        let mut low = stats.min()?.as_secs_f64().max(1e-6);
        let mut high = stats.max()?.as_secs_f64().max(low);
        if high / low < MIN_RATIO {
            let middle = (low * high).sqrt();
            low = middle / MIN_RATIO.sqrt();
            high = middle * MIN_RATIO.sqrt();
        }
        let mut counts = vec![0; ranges];
        for (latency, count) in stats.latencies() {
            let share = (latency.as_secs_f64() / low).ln() / (high / low).ln();
            let range = (share * ranges as f64) as usize;
            if let Some(last) = ranges.checked_sub(1) {
                counts[range.min(last)] += count;
            }
        }
        Some(Self { low, high, counts })
    }

    /// Latency in seconds at a share of the way through the ranges.
    pub fn latency_at(&self, share: f64) -> f64 {
        self.low * (self.high / self.low).powf(share)
    }
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use ratatui::style::Color;

    use super::*;

    /// Draws bars with shares of failed and successful requests.
    fn draw(height: u16, bars: &[(f64, f64)]) -> Buffer {
        let area = Rect::new(0, 0, bars.len() as u16, height);
        let mut buf = Buffer::empty(area);
        let bars = bars.iter().map(|&(failed, ok)| Bar {
            parts: [(failed, Color::Red.into()), (ok, Color::Green.into())],
        });
        draw_bars(&mut buf, area, bars);
        buf
    }

    fn text(buf: &Buffer) -> Vec<String> {
        let rows = buf.content().chunks(buf.area.width.into());
        rows.map(|row| row.iter().map(|cell| cell.symbol()).collect())
            .collect()
    }

    #[test]
    fn bars_have_a_resolution_of_an_eighth_of_a_row() {
        let shares = [0.0, 0.0001, 0.25, 0.5, 0.75, 1.0, 9.0];
        let buf = draw(2, &shares.map(|share| (0.0, share)));
        assert_eq!(text(&buf), ["    ▄██", " ▁▄████"]);
    }

    #[test]
    fn parts_of_a_bar_are_stacked() {
        let buf = draw(2, &[(0.25, 0.75), (0.5, 0.25), (0.0001, 0.75)]);
        assert_eq!(text(&buf), ["█▄▅", "▄█▁"]);
        let colors = |x, y| (buf[(x, y)].fg, buf[(x, y)].bg);
        assert_eq!(colors(0, 0), (Color::Green, Color::Reset));
        assert_eq!(colors(0, 1), (Color::Red, Color::Green));
        assert_eq!(colors(1, 0), (Color::Green, Color::Reset));
        assert_eq!(colors(1, 1), (Color::Red, Color::Reset));
        // A few failures are visible, but do not look like many.
        assert_eq!(colors(2, 0), (Color::Green, Color::Reset));
        assert_eq!(colors(2, 1), (Color::Red, Color::Green));
    }

    #[test]
    fn a_bar_below_one_row_shows_its_larger_part() {
        let buf = draw(1, &[(0.125, 0.5), (0.5, 0.125)]);
        assert_eq!(text(&buf), ["▅▅"]);
        assert_eq!(buf[(0, 0)].fg, Color::Green);
        assert_eq!(buf[(1, 0)].fg, Color::Red);
    }

    #[test]
    fn axes_end_at_a_round_number() {
        for (highest, end) in [
            (0.0, 1.0),
            (0.2, 0.25),
            (1.0, 1.2),
            (24.9, 30.0),
            (672.0, 800.0),
            (790.0, 1000.0),
            (233_199.0, 250_000.0),
        ] {
            let actual = axis_end(highest);
            assert!((actual - end).abs() < 1e-9, "{highest}: {actual}");
        }
    }

    #[test]
    fn ranges_of_a_distribution_grow_by_the_same_factor() {
        let mut stats = Stats::default();
        assert!(Distribution::new(&stats, 3).is_none());
        for millis in [1, 9, 11, 99, 101, 1000] {
            stats.record_success(Duration::from_millis(millis));
        }
        let distribution = Distribution::new(&stats, 3).unwrap();
        assert_eq!(distribution.counts, [2, 2, 2]);
        assert!((distribution.latency_at(0.0) - 0.001).abs() < 1e-5);
        assert!((distribution.latency_at(1.0) - 1.0).abs() < 1e-2);
        assert!(Distribution::new(&stats, 0).unwrap().counts.is_empty());
    }

    #[test]
    fn equal_latencies_are_in_the_middle() {
        let mut stats = Stats::default();
        stats.record_success(Duration::from_millis(5));
        assert_eq!(Distribution::new(&stats, 3).unwrap().counts, [0, 1, 0]);
        let mut stats = Stats::default();
        stats.record_success(Duration::ZERO);
        assert_eq!(Distribution::new(&stats, 3).unwrap().counts, [1, 0, 0]);
    }
}
