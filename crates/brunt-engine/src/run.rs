use std::panic;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, OnceLock, PoisonError};
use std::thread;
use std::time::{Duration, Instant};

use brunt_stats::{FailureSamples, Stats};
use tokio::sync::{Semaphore, watch};
use tokio::task::JoinHandle;

use crate::crew;
use crate::health::Health;
use crate::load_test::LoadTest;
use crate::schedule::{Arrivals, Timeline};
use crate::timer::Timer;
use crate::{EngineError, LoadConfig, LoadModel};

/// Virtual users that run their setup at the same time. A login endpoint
/// should not fail just because every user of the test signs in at once.
const PARALLEL_SETUPS: usize = 32;

impl LoadTest {
    /// Starts the test in the background. Must be called in a Tokio runtime.
    pub fn start(self) -> LoadHandle {
        let shared = Arc::new(Shared::new(self));
        let task = tokio::spawn(crew::run(Arc::clone(&shared)));
        LoadHandle { shared, task }
    }
}

/// A running load test. Dropping it aborts the test.
#[derive(Debug)]
pub struct LoadHandle {
    shared: Arc<Shared>,
    task: JoinHandle<Result<(), EngineError>>,
}

/// What a load test is doing.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Phase {
    /// The virtual users run the setup steps.
    Setup,
    Warmup,
    Measuring,
    /// Waiting for the last responses.
    Finishing,
    Finished,
    /// [`LoadHandle::finish`] returns an error.
    Aborted,
}

impl LoadHandle {
    /// Results so far.
    pub fn snapshot(&self) -> LoadResult {
        self.shared.result()
    }

    pub fn phase(&self) -> Phase {
        let shared = &self.shared;
        if self.task.is_finished() {
            return if shared.succeeded.load(Ordering::Relaxed) {
                Phase::Finished
            } else {
                Phase::Aborted
            };
        }
        let Some(timeline) = shared.timeline.get() else {
            return Phase::Setup;
        };
        let now = Instant::now();
        if now >= shared.end(timeline) {
            Phase::Finishing
        } else if now < timeline.measure {
            Phase::Warmup
        } else {
            Phase::Measuring
        }
    }

    pub fn config(&self) -> &LoadConfig {
        &self.shared.test.config
    }

    /// Current number of virtual users.
    pub fn vus(&self) -> usize {
        *self.shared.vus.borrow()
    }

    /// Changes the number of virtual users, but not to less than one.
    ///
    /// New ones run the setup steps first. If that fails for one, the test goes
    /// on with the ones before it and a warning. Surplus ones stop after their
    /// current iteration.
    pub fn set_vus(&self, vus: usize) {
        let changed = self.shared.vus.send_if_modified(|current| {
            let previous = std::mem::replace(current, vus.max(1));
            *current != previous
        });
        if changed {
            self.shared.vus_changed.store(true, Ordering::Relaxed);
        }
    }

    /// Ends the test early. No more requests are sent, but
    /// [`finish`](Self::finish) still waits for those in flight.
    pub fn stop(&self) {
        self.shared.stopped.send_if_modified(|stopped| {
            let first = stopped.is_none();
            stopped.get_or_insert_with(Instant::now);
            first
        });
    }

    /// Whether [`finish`](Self::finish) would return at once.
    pub fn is_finished(&self) -> bool {
        self.task.is_finished()
    }

    /// Waits until the test is over.
    pub async fn finish(mut self) -> Result<LoadResult, EngineError> {
        match (&mut self.task).await {
            Ok(outcome) => outcome.map(|()| self.shared.result()),
            Err(err) => panic::resume_unwind(err.into_panic()),
        }
    }
}

impl Drop for LoadHandle {
    fn drop(&mut self) {
        self.task.abort();
    }
}

/// Measurements of a load test, without setup and warmup.
#[derive(Debug, Clone)]
pub struct LoadResult {
    /// Measured time. Shorter than configured if the test was stopped early.
    pub elapsed: Duration,
    /// Results of each step, in the order of the plan.
    pub steps: Vec<StepResult>,
    /// The most recent failures of all steps.
    pub failures: FailureSamples,
    /// Explains why this machine limited the test, if it did.
    pub client_bottleneck: Option<String>,
    /// Other reasons to be careful with the results.
    pub warnings: Vec<String>,
}

/// Measurements of one step.
#[derive(Debug, Clone, PartialEq)]
pub struct StepResult {
    pub name: String,
    /// File that defines the step.
    pub source: Option<PathBuf>,
    pub stats: Stats,
}

impl LoadResult {
    /// Results of all steps together.
    pub fn summary(&self) -> Stats {
        let mut summary = Stats::default();
        for step in &self.steps {
            summary.merge(&step.stats);
        }
        summary
    }
}

/// Everything the virtual users of a test have in common.
#[derive(Debug)]
pub(crate) struct Shared {
    pub test: LoadTest,
    /// Set once the first virtual users are ready.
    pub timeline: OnceLock<Timeline>,
    pub stopped: watch::Sender<Option<Instant>>,
    /// Number of virtual users there should be.
    pub vus: watch::Sender<usize>,
    vus_changed: AtomicBool,
    pub setups: Semaphore,
    /// Next iteration of a fixed-rate test that no virtual user has taken.
    pub next_iteration: AtomicU64,
    /// Each virtual user records into one of a few shards. One per user would
    /// take a lot of memory, and a single one would be fought over.
    shards: Vec<Mutex<Shard>>,
    pub timer: Timer,
    pub health: Health,
    pub warnings: Mutex<Vec<String>>,
    pub succeeded: AtomicBool,
}

#[derive(Debug)]
pub(crate) struct Shard {
    pub steps: Vec<Stats>,
    pub failures: FailureSamples,
    /// Iterations that were due in the measured time and did start.
    pub iterations: u64,
}

impl Shared {
    fn new(test: LoadTest) -> Self {
        let threads = thread::available_parallelism().map_or(1, usize::from);
        let shards = (0..threads)
            .map(|_| {
                Mutex::new(Shard {
                    steps: vec![Stats::default(); test.plan.steps.len()],
                    failures: no_failures(&test.config),
                    iterations: 0,
                })
            })
            .collect();
        Self {
            timeline: OnceLock::new(),
            stopped: watch::Sender::new(None),
            vus: watch::Sender::new(test.config.model.vus()),
            vus_changed: AtomicBool::new(false),
            setups: Semaphore::new(PARALLEL_SETUPS),
            next_iteration: AtomicU64::new(0),
            shards,
            timer: Timer::new(),
            health: Health::default(),
            warnings: Mutex::new(Vec::new()),
            succeeded: AtomicBool::new(false),
            test,
        }
    }

    pub fn shard(&self, user: usize) -> &Mutex<Shard> {
        &self.shards[user % self.shards.len()]
    }

    pub fn arrivals(&self) -> Option<Arrivals> {
        let steps = self.test.plan.steps.len();
        match self.test.config.model {
            LoadModel::FixedConcurrency { .. } => None,
            LoadModel::FixedRate { rps, .. } => Some(Arrivals::new(rps, steps)),
        }
    }

    /// When the test ends or ended.
    pub fn end(&self, timeline: &Timeline) -> Instant {
        let stopped = *self.stopped.borrow();
        stopped.map_or(timeline.end, |at| at.min(timeline.end))
    }

    pub async fn wait_for_stop(&self) {
        let mut stopped = self.stopped.subscribe();
        // Cannot fail, because `self` keeps the sender.
        let _ = stopped.wait_for(Option::is_some).await;
    }

    pub async fn wait_for_end(&self, timeline: &Timeline) {
        tokio::select! {
            () = tokio::time::sleep_until(timeline.end.into()) => {}
            () = self.wait_for_stop() => {}
        }
    }

    fn result(&self) -> LoadResult {
        let plan = &self.test.plan;
        let mut steps = vec![Stats::default(); plan.steps.len()];
        let mut failures = no_failures(&self.test.config);
        let mut iterations = 0;
        for shard in &self.shards {
            let shard = lock(shard);
            for (total, stats) in steps.iter_mut().zip(&shard.steps) {
                total.merge(stats);
            }
            failures.merge(&mut shard.failures.clone());
            iterations += shard.iterations;
        }
        let steps = plan.steps.iter().zip(steps);
        let mut result = LoadResult {
            elapsed: Duration::ZERO,
            steps: steps
                .map(|(step, stats)| StepResult {
                    name: step.name().to_owned(),
                    source: step.source_path().map(Into::into),
                    stats,
                })
                .collect(),
            failures,
            client_bottleneck: self.health.bottleneck(),
            warnings: lock(&self.warnings).clone(),
        };
        if self.vus_changed.load(Ordering::Relaxed) {
            result.warnings.push(
                "the number of virtual users was changed during the test, so its results cannot \
                 be compared with other runs"
                    .into(),
            );
        }
        if let Some(timeline) = self.timeline.get() {
            let until = self.end(timeline).min(Instant::now());
            result.elapsed = until.saturating_duration_since(timeline.measure);
            result
                .warnings
                .extend(self.missed_rate(timeline, until, iterations));
        }
        result
    }

    /// Describes how far a fixed-rate test fell behind, if it did.
    fn missed_rate(&self, timeline: &Timeline, until: Instant, started: u64) -> Option<String> {
        let arrivals = self.arrivals()?;
        let due_before =
            |time: Instant| arrivals.due_before(time.saturating_duration_since(timeline.start));
        let due = due_before(until).saturating_sub(due_before(timeline.measure));
        let missed = due.saturating_sub(started);
        // A few may be about to start or have been cut off by the end.
        if missed * 100 <= due {
            return None;
        }
        let steps = self.test.plan.steps.len() as u64;
        let vus = *self.vus.borrow();
        Some(format!(
            "the target rate was not reached: {} of {} requests were never sent because all \
             {vus} virtual users were waiting for responses. Real latencies would be higher \
             than reported. Allow more virtual users, or lower the rate if the server cannot \
             handle it",
            missed * steps,
            due * steps,
        ))
    }
}

fn no_failures(config: &LoadConfig) -> FailureSamples {
    if config.redact {
        FailureSamples::new(config.failure_samples)
    } else {
        FailureSamples::without_redaction(config.failure_samples)
    }
}

/// Data stays usable even if a thread panicked while holding the lock.
pub(crate) fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}
