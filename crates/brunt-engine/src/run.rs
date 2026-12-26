use std::panic;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, OnceLock, PoisonError};
use std::thread;
use std::time::{Duration, Instant};

use brunt_http::Client;
use brunt_plan::{CompiledStep, ExecutionPlan};
use brunt_stats::{ErrorKind, FailureSample, FailureSamples, Stats};
use tokio::sync::watch;
use tokio::task::{JoinHandle, JoinSet};

use crate::health::Health;
use crate::schedule::{Arrivals, Timeline};
use crate::user::{Failure, Outcome, VirtualUser, unsent_sample};
use crate::{EngineError, LoadConfig, LoadModel};

/// Virtual users that run their setup at the same time. A login endpoint
/// should not fail just because every user of the test signs in at once.
const PARALLEL_SETUPS: usize = 32;

/// A load test that is ready to start.
#[derive(Debug)]
pub struct LoadTest {
    plan: ExecutionPlan,
    config: LoadConfig,
    client: Client,
}

impl LoadTest {
    /// Checks the settings and that every known host of `plan` is allowed.
    ///
    /// Hosts that depend on a response are checked before a request is sent to
    /// them, as are redirects. Reaching one that is not allowed aborts the test.
    pub fn new(plan: ExecutionPlan, mut config: LoadConfig) -> Result<Self, EngineError> {
        config.validate()?;
        if plan.steps.is_empty() {
            return Err(EngineError::InvalidConfig("the plan has no steps"));
        }
        let mut allowed = config.client.allow_hosts.take().unwrap_or_default();
        allowed.extend(plan.allow_hosts.iter().cloned());
        config.client.allow_hosts = Some(allowed);
        let hosts = plan.target_hosts();
        if let Some(host) = hosts.into_iter().find(|h| !config.client.allows_host(h)) {
            return Err(EngineError::HostNotAllowed { host });
        }
        let client = Client::new(config.client.clone()).map_err(EngineError::Client)?;
        Ok(Self {
            plan,
            config,
            client,
        })
    }

    /// Starts the test in the background. Must be called in a Tokio runtime.
    pub fn start(self) -> LoadHandle {
        let shared = Arc::new(Shared::new(self));
        let task = tokio::spawn(run(Arc::clone(&shared)));
        LoadHandle { shared, task }
    }
}

/// A running load test. Dropping it aborts the test.
#[derive(Debug)]
pub struct LoadHandle {
    shared: Arc<Shared>,
    task: JoinHandle<Result<(), EngineError>>,
}

impl LoadHandle {
    /// Results so far.
    pub fn snapshot(&self) -> LoadResult {
        self.shared.result()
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
struct Shared {
    plan: ExecutionPlan,
    config: LoadConfig,
    client: Client,
    /// Secrets known before the test starts.
    secrets: Vec<String>,
    /// Set once every virtual user is ready.
    timeline: OnceLock<Timeline>,
    stopped: watch::Sender<Option<Instant>>,
    /// Next iteration of a fixed-rate test that no virtual user has taken.
    next_iteration: AtomicU64,
    /// Each virtual user records into one of a few shards. One per user would
    /// take a lot of memory, and a single one would be fought over.
    shards: Vec<Mutex<Shard>>,
    health: Health,
}

#[derive(Debug)]
struct Shard {
    steps: Vec<Stats>,
    failures: FailureSamples,
    /// Iterations that were due in the measured time and did start.
    iterations: u64,
}

impl Shared {
    fn new(test: LoadTest) -> Self {
        let LoadTest {
            plan,
            config,
            client,
        } = test;
        let threads = thread::available_parallelism().map_or(1, usize::from);
        let shards = (0..threads.min(config.model.vus()))
            .map(|_| {
                Mutex::new(Shard {
                    steps: vec![Stats::default(); plan.steps.len()],
                    failures: no_failures(&config),
                    iterations: 0,
                })
            })
            .collect();
        Self {
            secrets: plan.secret_values(&plan.initial_vars),
            plan,
            config,
            client,
            timeline: OnceLock::new(),
            stopped: watch::Sender::new(None),
            next_iteration: AtomicU64::new(0),
            shards,
            health: Health::default(),
        }
    }

    fn new_user(&self) -> VirtualUser {
        VirtualUser {
            session: self.client.session(),
            vars: self.plan.new_vu_state(),
        }
    }

    fn arrivals(&self) -> Option<Arrivals> {
        match self.config.model {
            LoadModel::FixedConcurrency { .. } => None,
            LoadModel::FixedRate { rps, .. } => Some(Arrivals::new(rps, self.plan.steps.len())),
        }
    }

    /// When the test ends or ended.
    fn end(&self, timeline: &Timeline) -> Instant {
        let stopped = *self.stopped.borrow();
        stopped.map_or(timeline.end, |at| at.min(timeline.end))
    }

    async fn wait_for_stop(&self) {
        let mut stopped = self.stopped.subscribe();
        // Cannot fail, because `self` keeps the sender.
        let _ = stopped.wait_for(Option::is_some).await;
    }

    fn redact(&self, samples: &mut FailureSamples, sample: FailureSample, user: &VirtualUser) {
        let mut secrets = user.vars.secret_values();
        secrets.extend(self.secrets.iter().map(String::as_str));
        samples.push_with_secrets(sample, &secrets);
    }

    fn result(&self) -> LoadResult {
        let mut steps = vec![Stats::default(); self.plan.steps.len()];
        let mut failures = no_failures(&self.config);
        let mut iterations = 0;
        for shard in &self.shards {
            let shard = lock(shard);
            for (total, stats) in steps.iter_mut().zip(&shard.steps) {
                total.merge(stats);
            }
            failures.merge(&mut shard.failures.clone());
            iterations += shard.iterations;
        }
        let steps = self.plan.steps.iter().zip(steps);
        let mut result = LoadResult {
            elapsed: Duration::ZERO,
            steps: steps
                .map(|(step, stats)| StepResult {
                    name: step.name().to_owned(),
                    stats,
                })
                .collect(),
            failures,
            client_bottleneck: self.health.bottleneck(),
            warnings: Vec::new(),
        };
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
        let steps = self.plan.steps.len() as u64;
        let vus = self.config.model.vus();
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

/// Counters stay usable even if a thread panicked while holding the lock.
fn lock(shard: &Mutex<Shard>) -> MutexGuard<'_, Shard> {
    shard.lock().unwrap_or_else(PoisonError::into_inner)
}

async fn run(shared: Arc<Shared>) -> Result<(), EngineError> {
    let users = tokio::select! {
        users = set_up(&shared) => users?,
        () = shared.wait_for_stop() => return Ok(()),
    };
    let config = &shared.config;
    let timeline = *shared
        .timeline
        .get_or_init(|| Timeline::new(Instant::now(), config.warmup, config.duration));

    let mut running = JoinSet::new();
    for (index, user) in users.into_iter().enumerate() {
        running.spawn(drive(Arc::clone(&shared), timeline, user, index));
    }
    let all_done = async {
        while let Some(outcome) = running.join_next().await {
            unwrap_task(outcome)?;
        }
        // With a fixed rate, the last request can be done before the end.
        tokio::select! {
            () = tokio::time::sleep_until(timeline.end.into()) => {}
            () = shared.wait_for_stop() => {}
        }
        Ok(())
    };
    let watch_health = async {
        tokio::time::sleep_until(timeline.measure.into()).await;
        shared.health.watch().await;
    };
    // Returning drops the set, which aborts the remaining users on an error.
    tokio::select! {
        outcome = all_done => outcome,
        () = watch_health => unreachable!("health is watched until cancelled"),
    }
}

/// Creates the virtual users and runs the setup steps of each.
async fn set_up(shared: &Arc<Shared>) -> Result<Vec<VirtualUser>, EngineError> {
    let vus = shared.config.model.vus();
    if shared.plan.setup.is_empty() {
        return Ok((0..vus).map(|_| shared.new_user()).collect());
    }
    let mut ready = Vec::with_capacity(vus);
    let mut running = JoinSet::new();
    for _ in 0..vus {
        if running.len() == PARALLEL_SETUPS {
            if let Some(user) = running.join_next().await {
                ready.push(unwrap_task(user)?);
            }
        }
        let shared = Arc::clone(shared);
        running.spawn(async move {
            let mut user = shared.new_user();
            for step in &shared.plan.setup {
                run_setup_step(&shared, &mut user, step).await?;
            }
            Ok(user)
        });
    }
    while let Some(user) = running.join_next().await {
        ready.push(unwrap_task(user)?);
    }
    Ok(ready)
}

async fn run_setup_step(
    shared: &Shared,
    user: &mut VirtualUser,
    step: &CompiledStep,
) -> Result<(), EngineError> {
    let sample = match user.run(step).await? {
        Outcome::Sent { failure: None, .. } => return Ok(()),
        Outcome::Sent {
            failure: Some(failure),
            ..
        } => failure.into_sample(Duration::ZERO),
        Outcome::NotSent(err) => unsent_sample(step, &err, Duration::ZERO),
    };
    Err(EngineError::Setup {
        step: step.name().to_owned(),
        message: redacted_message(shared, user, sample),
    })
}

fn redacted_message(shared: &Shared, user: &VirtualUser, sample: FailureSample) -> String {
    let mut samples = FailureSamples::new(1);
    shared.redact(&mut samples, sample, user);
    let message = samples.iter().next().map(|sample| sample.message.clone());
    message.unwrap_or_default()
}

fn unwrap_task<T>(outcome: Result<T, tokio::task::JoinError>) -> T {
    outcome.unwrap_or_else(|err| panic::resume_unwind(err.into_panic()))
}

/// Runs iterations of the plan until the test is over.
async fn drive(
    shared: Arc<Shared>,
    timeline: Timeline,
    user: VirtualUser,
    index: usize,
) -> Result<(), EngineError> {
    let mut worker = Worker {
        shard: &shared.shards[index % shared.shards.len()],
        shared: &shared,
        timeline,
        user,
    };
    match shared.arrivals() {
        None => {
            while !worker.is_over() {
                worker.iterate(None).await?;
            }
        }
        Some(arrivals) => {
            while let Some(queued_since) = worker.next_arrival(arrivals).await {
                worker.iterate(queued_since).await?;
            }
        }
    }
    Ok(())
}

struct Worker<'a> {
    shared: &'a Shared,
    shard: &'a Mutex<Shard>,
    timeline: Timeline,
    user: VirtualUser,
}

impl Worker<'_> {
    fn is_over(&self) -> bool {
        Instant::now() >= self.shared.end(&self.timeline)
    }

    /// Takes the next iteration of a fixed-rate test and waits until it is
    /// due, or returns `None` if the test is over.
    ///
    /// If the iteration was overdue because no user was free to take it, also
    /// returns since when. Being woken up late does not count: that delay is
    /// the load generator's and not something the server caused.
    async fn next_arrival(&self, arrivals: Arrivals) -> Option<Option<Instant>> {
        let iteration = self.shared.next_iteration.fetch_add(1, Ordering::Relaxed);
        let due = self.timeline.start + arrivals.due(iteration);
        if due >= self.timeline.end || self.is_over() {
            return None;
        }
        let queued_since = if due > Instant::now() {
            tokio::select! {
                biased;
                () = self.shared.wait_for_stop() => return None,
                () = tokio::time::sleep_until(due.into()) => None,
            }
        } else {
            Some(due)
        };
        if self.is_measured(due) {
            lock(self.shard).iterations += 1;
        }
        Some(queued_since.filter(|_| self.shared.config.correct_coordinated_omission))
    }

    /// Runs the steps of the plan once.
    async fn iterate(&mut self, queued_since: Option<Instant>) -> Result<(), EngineError> {
        let shared = self.shared;
        let steps = &shared.plan.steps;
        let mut unsent = 0;
        for (index, step) in steps.iter().enumerate() {
            if index > 0 && self.is_over() {
                break;
            }
            // Later steps are due once the previous response has arrived.
            let queued_since = queued_since.filter(|_| index == 0);
            match self.user.run(step).await? {
                Outcome::Sent {
                    sent,
                    finished,
                    failure,
                } => {
                    let since = queued_since.unwrap_or(sent);
                    self.record(index, since, finished, failure);
                }
                Outcome::NotSent(err) => {
                    let since = queued_since.unwrap_or_else(Instant::now);
                    let sample = unsent_sample(step, &err, self.time_of(since));
                    unsent += 1;
                    if unsent == steps.len() {
                        // Going on would only repeat this without a pause.
                        return Err(EngineError::NothingToSend {
                            step: step.name().to_owned(),
                            message: redacted_message(shared, &self.user, sample),
                        });
                    }
                    if self.is_measured(since) {
                        let mut shard = lock(self.shard);
                        shard.steps[index].record_failure(ErrorKind::Assertion);
                        shared.redact(&mut shard.failures, sample, &self.user);
                    }
                }
            }
        }
        Ok(())
    }

    fn record(
        &self,
        step: usize,
        since: Instant,
        finished: Instant,
        failure: Option<Box<Failure>>,
    ) {
        if !self.is_measured(since) {
            return;
        }
        let Some(failure) = failure else {
            let latency = finished.saturating_duration_since(since);
            lock(self.shard).steps[step].record_success(latency);
            return;
        };
        let kind = failure.kind();
        let sample = failure.into_sample(self.time_of(since));
        let mut shard = lock(self.shard);
        shard.steps[step].record_failure(kind);
        self.shared.redact(&mut shard.failures, sample, &self.user);
    }

    fn is_measured(&self, since: Instant) -> bool {
        (self.timeline.measure..self.timeline.end).contains(&since)
    }

    /// Measured time that had passed at `instant`.
    fn time_of(&self, instant: Instant) -> Duration {
        instant.saturating_duration_since(self.timeline.measure)
    }
}
