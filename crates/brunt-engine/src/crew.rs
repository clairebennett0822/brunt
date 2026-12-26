//! Keeps the right number of virtual users running and drives each of them.

use std::collections::BTreeSet;
use std::panic;
use std::sync::Arc;
use std::sync::atomic::Ordering;
use std::time::{Duration, Instant};

use brunt_stats::{ErrorKind, FailureSample, RequestSample, ResponseSample};
use tokio::task::JoinSet;

use crate::EngineError;
use crate::run::{Shared, lock};
use crate::schedule::{Arrivals, Timeline};
use crate::user::{Exchange, Outcome, VirtualUser, unsent_request};

/// Runs a whole test.
pub(crate) async fn run(shared: Arc<Shared>) -> Result<(), EngineError> {
    let users = tokio::select! {
        users = set_up(&shared) => users?,
        () = shared.wait_for_stop() => Vec::new(),
    };
    if !users.is_empty() {
        run_with(&shared, users).await?;
    }
    shared.succeeded.store(true, Ordering::Relaxed);
    Ok(())
}

/// Creates the first virtual users.
async fn set_up(shared: &Arc<Shared>) -> Result<Vec<VirtualUser>, EngineError> {
    let mut running = JoinSet::new();
    for _ in 0..shared.test.config.model.vus() {
        running.spawn(ready_user(Arc::clone(shared)));
    }
    let mut users = Vec::with_capacity(running.len());
    while let Some(user) = running.join_next().await {
        users.push(unwrap_task(user)?);
    }
    Ok(users)
}

async fn ready_user(shared: Arc<Shared>) -> Result<VirtualUser, EngineError> {
    let _permit = shared.setups.acquire().await;
    shared.test.ready_user().await
}

async fn run_with(shared: &Arc<Shared>, users: Vec<VirtualUser>) -> Result<(), EngineError> {
    let config = &shared.test.config;
    let timeline = *shared
        .timeline
        .get_or_init(|| Timeline::new(Instant::now(), config.warmup, config.duration));
    let mut crew = Crew {
        shared,
        timeline,
        running: JoinSet::new(),
        active: BTreeSet::new(),
    };
    for (index, user) in users.into_iter().enumerate() {
        crew.start(index, Some(user));
    }
    let work = async {
        crew.work().await?;
        // With a fixed rate, the last request can be done before the end.
        shared.wait_for_end(&timeline).await;
        Ok(())
    };
    let watch_health = async {
        tokio::time::sleep_until(timeline.measure.into()).await;
        shared.health.watch(&shared.timer).await;
    };
    // Returning drops the crew, which aborts the remaining users on an error.
    tokio::select! {
        outcome = work => outcome,
        () = watch_health => unreachable!("health is watched until cancelled"),
    }
}

/// Why a virtual user stopped.
enum End {
    /// There is nothing left to start.
    TestOver,
    /// There were more virtual users than wanted.
    Surplus,
    /// A virtual user added during the test failed its setup.
    NotReady(EngineError),
}

struct Crew<'a> {
    shared: &'a Arc<Shared>,
    timeline: Timeline,
    running: JoinSet<(usize, Result<End, EngineError>)>,
    /// Indices of the running virtual users.
    active: BTreeSet<usize>,
}

impl Crew<'_> {
    /// Runs until no virtual user has anything left to do.
    async fn work(&mut self) -> Result<(), EngineError> {
        let mut wanted = self.shared.vus.subscribe();
        let mut over = false;
        loop {
            let vus = *wanted.borrow_and_update();
            over = over || Instant::now() >= self.shared.end(&self.timeline);
            if !over {
                for index in 0..vus {
                    if !self.active.contains(&index) {
                        self.start(index, None);
                    }
                }
            }
            let ended = tokio::select! {
                ended = self.running.join_next() => ended,
                _ = wanted.changed() => continue,
            };
            let Some(ended) = ended else {
                return Ok(());
            };
            let (index, end) = unwrap_task(ended);
            self.active.remove(&index);
            match end? {
                End::TestOver => over = true,
                End::Surplus => {}
                End::NotReady(err) => {
                    // Without this the user would be started again and again.
                    let lowered = self.shared.vus.send_if_modified(|vus| {
                        let previous = std::mem::replace(vus, index.min(*vus));
                        *vus != previous
                    });
                    if lowered {
                        lock(&self.shared.warnings)
                            .push(format!("could not add virtual user {}: {err}", index + 1));
                    }
                }
            }
        }
    }

    fn start(&mut self, index: usize, user: Option<VirtualUser>) {
        self.active.insert(index);
        let shared = Arc::clone(self.shared);
        let timeline = self.timeline;
        self.running.spawn(async move {
            let user = match user {
                Some(user) => user,
                None => {
                    let user = tokio::select! {
                        user = ready_user(Arc::clone(&shared)) => user,
                        () = shared.wait_for_end(&timeline) => return (index, Ok(End::TestOver)),
                    };
                    match user {
                        Ok(user) => user,
                        Err(err) => return (index, Ok(End::NotReady(err))),
                    }
                }
            };
            let worker = Worker {
                shared: &shared,
                timeline,
                index,
                user,
            };
            (index, worker.drive().await)
        });
    }
}

struct Worker<'a> {
    shared: &'a Shared,
    timeline: Timeline,
    index: usize,
    user: VirtualUser,
}

impl Worker<'_> {
    /// Runs iterations of the plan until the test is over.
    async fn drive(mut self) -> Result<End, EngineError> {
        let arrivals = self.shared.arrivals();
        loop {
            if Instant::now() >= self.shared.end(&self.timeline) {
                return Ok(End::TestOver);
            }
            if self.index >= *self.shared.vus.borrow() {
                return Ok(End::Surplus);
            }
            let queued_since = match arrivals {
                None => None,
                Some(arrivals) => match self.next_arrival(arrivals).await {
                    Some(queued_since) => queued_since,
                    None => return Ok(End::TestOver),
                },
            };
            self.iterate(queued_since).await?;
        }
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
        if due >= self.timeline.end {
            return None;
        }
        let queued_since = if due > Instant::now() {
            tokio::select! {
                biased;
                () = self.shared.wait_for_stop() => return None,
                () = self.shared.timer.sleep_until(due) => None,
            }
        } else {
            Some(due)
        };
        if self.is_measured(due) {
            lock(self.shared.shard(self.index)).iterations += 1;
        }
        let correct = self.shared.test.config.correct_coordinated_omission;
        Some(queued_since.filter(|_| correct))
    }

    /// Runs the steps of the plan once.
    async fn iterate(&mut self, queued_since: Option<Instant>) -> Result<(), EngineError> {
        let steps = &self.shared.test.plan.steps;
        let mut unsent = 0;
        for (index, step) in steps.iter().enumerate() {
            // Later steps are due once the previous response has arrived.
            let queued_since = queued_since.filter(|_| index == 0);
            let (shared, timeline) = (self.shared, self.timeline);
            let is_over = |now| now >= shared.end(&timeline);
            match self.user.run(step, is_over).await? {
                Outcome::TooLate => break,
                Outcome::Sent(exchange) => {
                    let since = queued_since.unwrap_or(exchange.sent);
                    self.record(index, since, *exchange);
                }
                Outcome::NotSent(err) => {
                    unsent += 1;
                    if unsent == steps.len() {
                        // Going on would only repeat this without a pause.
                        return Err(EngineError::NothingToSend {
                            step: step.name().to_owned(),
                            message: self.shared.test.redact(&err.to_string(), &self.user),
                        });
                    }
                    let since = queued_since.unwrap_or_else(Instant::now);
                    if self.is_measured(since) {
                        let message = format!("request not sent: {err}");
                        let failure = (ErrorKind::Assertion, message);
                        self.record_failure(index, since, failure, (unsent_request(step), None));
                    }
                }
            }
        }
        Ok(())
    }

    fn record(&self, step: usize, since: Instant, exchange: Exchange) {
        if !self.is_measured(since) {
            return;
        }
        if exchange.failure.is_some() {
            let samples = exchange.samples();
            if let Some(failure) = exchange.failure {
                self.record_failure(step, since, failure, samples);
            }
        } else {
            let latency = exchange.finished.saturating_duration_since(since);
            lock(self.shared.shard(self.index)).steps[step].record_success(latency);
        }
    }

    fn record_failure(
        &self,
        step: usize,
        since: Instant,
        (kind, message): (ErrorKind, String),
        (request, response): (RequestSample, Option<ResponseSample>),
    ) {
        let sample = FailureSample {
            at: self.time_of(since),
            step,
            kind,
            message,
            request,
            response,
        };
        let secrets = self.shared.test.secrets(&self.user);
        let mut shard = lock(self.shared.shard(self.index));
        shard.steps[step].record_failure(kind);
        shard.failures.push_with_secrets(sample, &secrets);
    }

    fn is_measured(&self, since: Instant) -> bool {
        (self.timeline.measure..self.shared.end(&self.timeline)).contains(&since)
    }

    /// Measured time that had passed at `instant`.
    fn time_of(&self, instant: Instant) -> Duration {
        instant.saturating_duration_since(self.timeline.measure)
    }
}

fn unwrap_task<T>(outcome: Result<T, tokio::task::JoinError>) -> T {
    outcome.unwrap_or_else(|err| panic::resume_unwind(err.into_panic()))
}
