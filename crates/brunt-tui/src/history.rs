use std::time::Duration;

use brunt_stats::Stats;

/// Time covered by one point.
const INTERVAL: Duration = Duration::from_secs(1);
/// Points to keep, which is also how many seconds the charts cover.
const CAPACITY: usize = 60;
/// Seconds the charts cover at least, so that the first points do not look
/// like big jumps.
const MIN_WINDOW: f64 = 10.0;

/// Measurements of about one second.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct Point {
    /// Measured time at the end of the interval.
    pub at: Duration,
    /// Successful requests per second.
    pub ok: f64,
    /// Failed requests per second.
    pub failed: f64,
    /// Missing if no request succeeded.
    pub p50: Option<Duration>,
    pub p99: Option<Duration>,
}

impl Point {
    pub fn rps(&self) -> f64 {
        self.ok + self.failed
    }
}

/// How the measurements developed over the last minute.
#[derive(Debug, Default)]
pub(crate) struct History {
    points: Vec<Point>,
    last_at: Duration,
    last: Stats,
}

impl History {
    /// Adds a point if an interval has passed since the last one.
    pub fn update(&mut self, elapsed: Duration, total: &Stats) {
        let interval = elapsed.saturating_sub(self.last_at);
        if interval < INTERVAL {
            return;
        }
        let added = total.since(&self.last);
        let counts = added.counts();
        if self.points.len() == CAPACITY {
            self.points.remove(0);
        }
        self.points.push(Point {
            at: elapsed,
            ok: counts.ok as f64 / interval.as_secs_f64(),
            failed: counts.failed as f64 / interval.as_secs_f64(),
            p50: added.percentile(50.0),
            p99: added.percentile(99.0),
        });
        self.last_at = elapsed;
        self.last = total.clone();
    }

    pub fn points(&self) -> &[Point] {
        &self.points
    }

    /// First and last second that the charts show.
    pub fn window(&self) -> [f64; 2] {
        let end = self.points.last().map_or(0.0, |last| last.at.as_secs_f64());
        let start = (end - CAPACITY as f64).max(0.0);
        [start, end.max(start + MIN_WINDOW)]
    }

    /// Successful and failed requests per second at a time in the window, or
    /// `None` if it is yet to come.
    pub fn rates_at(&self, seconds: f64) -> Option<[f64; 2]> {
        let at = |point: &Point| point.at.as_secs_f64();
        let next = self.points.partition_point(|point| at(point) < seconds);
        let after = self.points.get(next)?;
        let Some(before) = next.checked_sub(1).map(|index| &self.points[index]) else {
            return Some([after.ok, after.failed]);
        };
        let share = (seconds - at(before)) / (at(after) - at(before));
        let between = |before: f64, after: f64| before + (after - before) * share;
        Some([
            between(before.ok, after.ok),
            between(before.failed, after.failed),
        ])
    }

    /// Seconds and milliseconds of the points that have a latency. The line
    /// begins where the interval of the first one does.
    pub fn latencies(&self, latency: fn(&Point) -> Option<Duration>) -> Vec<(f64, f64)> {
        let millis = |point| latency(point).map(|latency| latency.as_secs_f64() * 1000.0);
        let mut line = Vec::new();
        let [mut begin, _] = self.window();
        for point in &self.points {
            let at = point.at.as_secs_f64();
            if let Some(millis) = millis(point) {
                if line.is_empty() {
                    line.push((begin, millis));
                }
                line.push((at, millis));
            }
            begin = at;
        }
        line
    }
}

#[cfg(test)]
mod tests {
    use brunt_stats::ErrorKind;

    use super::*;

    #[test]
    fn each_point_covers_only_its_interval() {
        let mut history = History::default();
        let mut stats = Stats::default();
        for second in 1..=CAPACITY as u64 + 5 {
            for _ in 0..second {
                stats.record_success(Duration::from_millis(second));
            }
            let end = Duration::from_secs(second);
            history.update(end - Duration::from_millis(1), &stats);
            history.update(end, &stats);
        }
        let points = history.points();
        assert_eq!(points.len(), CAPACITY);
        let last = points[CAPACITY - 1];
        assert_eq!((last.at, last.rps()), (Duration::from_secs(65), 65.0));
        assert_eq!(last.p50.unwrap().as_millis(), 65);
        assert_eq!(history.window(), [5.0, 65.0]);

        history.update(Duration::from_secs(66), &stats);
        let idle = history.points()[CAPACITY - 1];
        assert_eq!((idle.rps(), idle.p50, idle.p99), (0.0, None, None));
    }

    #[test]
    fn rates_between_two_points_are_interpolated() {
        let mut history = History::default();
        assert_eq!(history.window(), [0.0, MIN_WINDOW]);
        assert_eq!(history.rates_at(0.5), None);

        let mut stats = Stats::default();
        for (second, requests) in [(1, 10), (2, 30)] {
            for _ in 0..requests {
                stats.record_success(Duration::from_millis(1));
                stats.record_failure(ErrorKind::Timeout);
                stats.record_failure(ErrorKind::Timeout);
            }
            history.update(Duration::from_secs(second), &stats);
        }
        assert_eq!(history.rates_at(0.2), Some([10.0, 20.0]));
        assert_eq!(history.rates_at(1.5), Some([20.0, 40.0]));
        assert_eq!(history.rates_at(2.0), Some([30.0, 60.0]));
        assert_eq!(history.rates_at(2.1), None);
    }

    #[test]
    fn latencies_begin_with_the_first_success() {
        let mut history = History::default();
        let mut stats = Stats::default();
        let seconds = |history: &History| -> Vec<f64> {
            let line = history.latencies(|point| point.p50);
            line.into_iter().map(|(seconds, _)| seconds).collect()
        };
        for second in 1..=3 {
            stats.record_failure(ErrorKind::Timeout);
            history.update(Duration::from_secs(second), &stats);
        }
        assert!(seconds(&history).is_empty());
        for second in 4..=5 {
            stats.record_success(Duration::from_millis(1));
            history.update(Duration::from_secs(second), &stats);
        }
        assert_eq!(seconds(&history), [3.0, 4.0, 5.0]);

        let mut history = History::default();
        history.update(Duration::from_secs(1), &stats);
        assert_eq!(seconds(&history), [0.0, 1.0]);
    }
}
