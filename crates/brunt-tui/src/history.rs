use std::time::Duration;

use brunt_stats::Stats;

/// Time covered by one point.
const INTERVAL: Duration = Duration::from_secs(1);
/// Points to keep, which is also how many seconds the chart covers.
pub(crate) const CAPACITY: usize = 60;

/// Measurements of about one second.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct Point {
    /// Measured time at the end of the interval.
    pub at: Duration,
    pub rps: f64,
    /// Missing if no request succeeded.
    pub p50: Option<Duration>,
    pub p99: Option<Duration>,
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
            rps: (counts.ok + counts.failed) as f64 / interval.as_secs_f64(),
            p50: added.percentile(50.0),
            p99: added.percentile(99.0),
        });
        self.last_at = elapsed;
        self.last = total.clone();
    }

    pub fn points(&self) -> &[Point] {
        &self.points
    }
}

#[cfg(test)]
mod tests {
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
        assert_eq!((last.at, last.rps), (Duration::from_secs(65), 65.0));
        assert_eq!(last.p50.unwrap().as_millis(), 65);

        history.update(Duration::from_secs(66), &stats);
        let idle = history.points()[CAPACITY - 1];
        assert_eq!((idle.rps, idle.p50, idle.p99), (0.0, None, None));
    }
}
