use std::collections::BTreeMap;
use std::time::Duration;

use hdrhistogram::Histogram;

/// Categorized failure reason so errors never pollute success latency histograms.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum ErrorKind {
    /// No connection or no complete response in time.
    Timeout,
    /// The host could not be resolved or refused the connection.
    Connect,
    /// The TLS handshake failed.
    Tls,
    /// The connection broke or the response was not valid HTTP.
    Protocol,
    /// The response has a status that counts as a failure.
    HttpStatus,
    /// The response arrived but did not meet an assertion.
    Assertion,
}

/// Snapshot of aggregate counters for a running or completed test.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct SummaryCounts {
    pub ok: u64,
    pub failed: u64,
}

/// Outcome counts and the latency distribution of successful requests.
///
/// Latencies have microsecond resolution and are accurate to 0.1%. They are
/// recorded as given: correcting for coordinated omission means passing the
/// time since a request was scheduled rather than since it was sent.
#[derive(Debug, Clone, PartialEq)]
pub struct Stats {
    /// Successful requests only, in microseconds.
    latency: Histogram<u64>,
    errors: BTreeMap<ErrorKind, u64>,
}

impl Default for Stats {
    fn default() -> Self {
        Self {
            latency: Histogram::new(3).expect("3 significant digits are supported"),
            errors: BTreeMap::new(),
        }
    }
}

impl Stats {
    pub fn record_success(&mut self, latency: Duration) {
        let micros = u64::try_from(latency.as_micros()).unwrap_or(u64::MAX);
        self.latency
            .record(micros)
            .expect("the histogram grows to fit any value");
    }

    pub fn record_failure(&mut self, kind: ErrorKind) {
        *self.errors.entry(kind).or_default() += 1;
    }

    /// Adds everything recorded in `other`.
    pub fn merge(&mut self, other: &Self) {
        self.latency
            .add(&other.latency)
            .expect("the histogram grows to fit any value");
        for (kind, count) in &other.errors {
            *self.errors.entry(*kind).or_default() += count;
        }
    }

    /// Returns what was recorded since `earlier`, a previous copy of this.
    ///
    /// # Panics
    ///
    /// If `earlier` contains anything that this does not.
    pub fn since(&self, earlier: &Self) -> Self {
        let mut latency = self.latency.clone();
        latency
            .subtract(&earlier.latency)
            .expect("`earlier` must be a previous copy");
        let mut errors = self.errors.clone();
        for (kind, count) in &earlier.errors {
            let total = errors.entry(*kind).or_default();
            *total = total
                .checked_sub(*count)
                .expect("`earlier` must be a previous copy");
        }
        errors.retain(|_, count| *count > 0);
        Self { latency, errors }
    }

    pub fn counts(&self) -> SummaryCounts {
        SummaryCounts {
            ok: self.latency.len(),
            failed: self.errors.values().sum(),
        }
    }

    /// Failure counts by kind, without kinds that never occurred.
    pub fn errors(&self) -> impl Iterator<Item = (ErrorKind, u64)> + '_ {
        self.errors.iter().map(|(kind, count)| (*kind, *count))
    }

    /// Latency that `percentile` percent of successful requests did not exceed,
    /// or `None` if none succeeded.
    pub fn percentile(&self, percentile: f64) -> Option<Duration> {
        self.latency_of(|latency| latency.value_at_percentile(percentile))
    }

    /// Lowest latency of a successful request, or `None` if none succeeded.
    pub fn min(&self) -> Option<Duration> {
        self.latency_of(Histogram::min)
    }

    /// Highest latency of a successful request, or `None` if none succeeded.
    pub fn max(&self) -> Option<Duration> {
        self.latency_of(Histogram::max)
    }

    /// Mean latency of successful requests, or `None` if none succeeded.
    pub fn mean(&self) -> Option<Duration> {
        self.latency_of(|latency| latency.mean().round() as u64)
    }

    /// Latencies of successful requests from lowest to highest, each with the
    /// number of requests that took this long.
    pub fn latencies(&self) -> impl Iterator<Item = (Duration, u64)> + '_ {
        self.latency.iter_recorded().map(|recorded| {
            let latency = Duration::from_micros(recorded.value_iterated_to());
            (latency, recorded.count_at_value())
        })
    }

    fn latency_of(&self, micros: impl Fn(&Histogram<u64>) -> u64) -> Option<Duration> {
        (!self.latency.is_empty()).then(|| Duration::from_micros(micros(&self.latency)))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn assert_close(actual: Option<Duration>, expected: Duration) {
        let actual = actual.expect("a latency");
        let error = actual.abs_diff(expected).as_secs_f64() / expected.as_secs_f64();
        assert!(error <= 0.001, "{actual:?} is not close to {expected:?}");
    }

    #[test]
    fn reports_percentiles_of_a_known_distribution() {
        let mut stats = Stats::default();
        for millis in 1..=1000 {
            stats.record_success(Duration::from_millis(millis));
        }
        assert_close(stats.percentile(50.0), Duration::from_millis(500));
        assert_close(stats.percentile(95.0), Duration::from_millis(950));
        assert_close(stats.percentile(99.0), Duration::from_millis(990));
        assert_close(stats.min(), Duration::from_millis(1));
        assert_close(stats.max(), Duration::from_millis(1000));
        assert_close(stats.mean(), Duration::from_micros(500_500));
    }

    #[test]
    fn lists_latencies_from_lowest_to_highest() {
        let mut stats = Stats::default();
        assert_eq!(stats.latencies().count(), 0);
        for millis in [20, 5, 20] {
            stats.record_success(Duration::from_millis(millis));
        }
        let (latencies, counts): (Vec<_>, Vec<_>) = stats.latencies().unzip();
        assert_eq!(counts, [1, 2]);
        assert_close(Some(latencies[0]), Duration::from_millis(5));
        assert_close(Some(latencies[1]), Duration::from_millis(20));
    }

    #[test]
    fn failures_do_not_affect_latency() {
        let mut stats = Stats::default();
        stats.record_failure(ErrorKind::Timeout);
        stats.record_failure(ErrorKind::HttpStatus);
        stats.record_failure(ErrorKind::Timeout);
        assert_eq!(stats.percentile(99.0), None);
        assert_eq!(stats.min(), None);
        assert_eq!(stats.max(), None);
        assert_eq!(stats.mean(), None);

        stats.record_success(Duration::from_millis(5));
        assert_close(stats.max(), Duration::from_millis(5));
        assert_eq!(stats.counts(), SummaryCounts { ok: 1, failed: 3 });
        let errors: Vec<_> = stats.errors().collect();
        assert_eq!(
            errors,
            [(ErrorKind::Timeout, 2), (ErrorKind::HttpStatus, 1)]
        );
    }

    #[test]
    fn merging_workers_equals_recording_in_one_place() {
        let mut single = Stats::default();
        let mut workers = vec![Stats::default(); 4];
        for request in 0..10_000_u64 {
            let worker = &mut workers[request as usize % 4];
            if request % 10 == 0 {
                single.record_failure(ErrorKind::Connect);
                worker.record_failure(ErrorKind::Connect);
            } else {
                // From microseconds to over an hour, so ranges differ.
                let latency = Duration::from_micros(request * request * 50);
                single.record_success(latency);
                worker.record_success(latency);
            }
        }
        let mut merged = Stats::default();
        for worker in &mut workers {
            merged.merge(&std::mem::take(worker));
            assert_eq!(worker.counts(), SummaryCounts::default());
        }
        assert_eq!(merged, single);
    }

    #[test]
    fn since_contains_only_what_was_added() {
        let mut stats = Stats::default();
        stats.record_success(Duration::from_secs(9));
        stats.record_failure(ErrorKind::Timeout);
        let earlier = stats.clone();
        let nothing = stats.since(&earlier);
        assert_eq!(nothing.counts(), SummaryCounts::default());
        assert_eq!((nothing.max(), nothing.errors().count()), (None, 0));

        stats.record_success(Duration::from_millis(5));
        stats.record_failure(ErrorKind::Tls);
        let added = stats.since(&earlier);
        assert_close(added.max(), Duration::from_millis(5));
        assert_eq!(added.counts(), SummaryCounts { ok: 1, failed: 1 });
        assert_eq!(added.errors().collect::<Vec<_>>(), [(ErrorKind::Tls, 1)]);
    }

    #[test]
    #[should_panic(expected = "`earlier` must be a previous copy")]
    fn since_rejects_errors_that_are_not_a_previous_copy() {
        let mut later = Stats::default();
        later.record_failure(ErrorKind::Tls);
        Stats::default().since(&later);
    }

    #[test]
    #[should_panic(expected = "`earlier` must be a previous copy")]
    fn since_rejects_latencies_that_are_not_a_previous_copy() {
        let mut later = Stats::default();
        later.record_success(Duration::from_millis(5));
        Stats::default().since(&later);
    }

    #[test]
    fn accepts_extreme_latencies() {
        let mut stats = Stats::default();
        stats.record_success(Duration::ZERO);
        stats.record_success(Duration::MAX);
        assert_eq!(stats.counts().ok, 2);
        assert_eq!(stats.min(), Some(Duration::ZERO));
    }
}
