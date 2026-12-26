use std::time::{Duration, Instant};

const NANOS_PER_SEC: u128 = 1_000_000_000;

/// When a test begins, starts being measured, and ends.
#[derive(Debug, Clone, Copy)]
pub(crate) struct Timeline {
    pub start: Instant,
    pub measure: Instant,
    pub end: Instant,
}

impl Timeline {
    pub fn new(start: Instant, warmup: Duration, duration: Duration) -> Self {
        let measure = start + warmup;
        Self {
            start,
            measure,
            end: measure + duration,
        }
    }
}

/// Due times of plan iterations at a fixed request rate.
#[derive(Debug, Clone, Copy)]
pub(crate) struct Arrivals {
    /// Requests per iteration.
    steps: u128,
    rps: u128,
}

impl Arrivals {
    pub fn new(rps: u64, steps: usize) -> Self {
        Self {
            steps: steps as u128,
            rps: rps.into(),
        }
    }

    /// Time from the start of the test until `iteration` is due.
    ///
    /// Computed from the start each time, so rounding never adds up.
    pub fn due(self, iteration: u64) -> Duration {
        let nanos = u128::from(iteration) * self.steps * NANOS_PER_SEC / self.rps;
        Duration::from_nanos(u64::try_from(nanos).unwrap_or(u64::MAX))
    }

    /// Number of iterations due earlier than `time` after the start.
    pub fn due_before(self, time: Duration) -> u64 {
        let count = (time.as_nanos() * self.rps).div_ceil(self.steps * NANOS_PER_SEC);
        u64::try_from(count).unwrap_or(u64::MAX)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn arrivals_keep_the_exact_rate() {
        for (rps, steps) in [(1, 1), (3, 1), (7, 3), (1_000, 1), (333_333, 4)] {
            let arrivals = Arrivals::new(rps, steps);
            assert_eq!(arrivals.due(0), Duration::ZERO);
            let hour = arrivals.due_before(Duration::from_secs(3600));
            assert_eq!(hour, (rps * 3600).div_ceil(steps as u64));
            for iteration in [1, 2, 1_000, 12_345] {
                let due = arrivals.due(iteration);
                assert_eq!(arrivals.due_before(due), iteration);
                assert_eq!(
                    arrivals.due_before(due + Duration::from_nanos(1)),
                    iteration + 1
                );
            }
        }
        assert_eq!(Arrivals::new(10, 1).due_before(Duration::ZERO), 0);
    }
}
