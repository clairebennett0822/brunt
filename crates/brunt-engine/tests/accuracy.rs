//! Compares results with the latencies a server is known to have.

mod support;

use std::time::Duration;

use brunt_engine::{LoadConfig, LoadModel, LoadResult, LoadTest};
use support::server::{Log, Reply, Served};
use support::{plan, start_server};
use tokio::sync::Mutex;

const BASELINE: Duration = Duration::from_millis(20);
const STALL: Duration = Duration::from_secs(1);
/// One request in this many stalls.
const STALL_EVERY: usize = 50;

fn service_time(index: usize) -> Duration {
    // Not the very first one, so that connecting does not add to a stall.
    if index % STALL_EVERY == STALL_EVERY / 2 {
        STALL
    } else {
        BASELINE
    }
}

/// Returns the result, and what the server did in the order of its replies.
async fn run(config: LoadConfig) -> (LoadResult, Vec<Served>) {
    let log = Log::default();
    let server_log = Log::clone(&log);
    let url = start_server(move |request| Reply {
        log: Some(Log::clone(&server_log)),
        ..Reply::after(service_time(request.index))
    })
    .await;
    let test = LoadTest::new(plan(&url, &[], &[("/", "")]), config).unwrap();
    let result = test.start().finish().await.unwrap();
    let served = log.lock().unwrap().clone();
    (result, served)
}

fn service_times(served: &[Served]) -> Vec<Duration> {
    let mut times: Vec<_> = served.iter().map(|s| s.replied - s.received).collect();
    times.sort();
    times
}

fn percentile(sorted: &[Duration], percent: f64) -> Duration {
    let rank = (sorted.len() as f64 * percent / 100.0).ceil() as usize;
    sorted[rank - 1]
}

fn tolerance(expected: Duration) -> Duration {
    Duration::from_millis(15) + expected / 10
}

/// `expected` follows from what the server did, so late timers of the server do
/// not matter. The rest of the way takes a little time, but never less than none.
#[track_caller]
fn assert_latency(actual: Option<Duration>, expected: Duration) {
    let actual = actual.unwrap();
    assert!(
        actual + Duration::from_millis(1) >= expected && actual <= expected + tolerance(expected),
        "{actual:?} instead of {expected:?}"
    );
}

/// These tests measure time, so they must not compete for the CPU.
static ONE_AT_A_TIME: Mutex<()> = Mutex::const_new(());

/// One virtual user cannot send while the server stalls, so the requests that
/// became due in the meantime have to wait. The correct latencies follow from
/// the server's behavior alone.
#[tokio::test(flavor = "multi_thread")]
async fn fixed_rate_corrects_coordinated_omission() {
    let _alone = ONE_AT_A_TIME.lock().await;
    const RPS: u64 = 15;
    // Enough to catch up after the first stall and to end before the second.
    const REQUESTS: u64 = 75;
    let model = LoadModel::FixedRate {
        rps: RPS,
        max_vus: 1,
    };
    let interval = Duration::from_secs(1) / RPS as u32;
    let corrected = LoadConfig::new(model, Duration::from_secs(REQUESTS / RPS));
    let uncorrected = LoadConfig {
        correct_coordinated_omission: false,
        ..corrected.clone()
    };
    let ((corrected, served), (uncorrected, uncorrected_served)) =
        tokio::join!(run(corrected), run(uncorrected));

    let stats = corrected.summary();
    assert_eq!(stats.counts().ok, REQUESTS);
    assert_eq!(stats.counts().failed, 0);
    assert_eq!(corrected.warnings, [""; 0]);
    let due = |index: usize| interval * index as u32;
    // No request arrives before it is due, and some arrive right then.
    let arrivals = served.iter().enumerate();
    let start = arrivals.map(|(i, s)| s.received - due(i)).min().unwrap();
    let mut free_at = start;
    let mut expected = Vec::new();
    for (index, request) in served.iter().enumerate() {
        let due = start + due(index);
        // Without a queue, a late start is the load generator's fault, and the
        // latency does not include it.
        let since = if free_at > due { due } else { request.received };
        expected.push(request.replied - since);
        free_at = request.replied;
    }
    expected.sort();
    for percent in [25.0, 50.0, 75.0, 90.0, 95.0, 99.0] {
        assert_latency(stats.percentile(percent), percentile(&expected, percent));
    }
    assert!(percentile(&expected, 90.0) > STALL / 2);

    // Timed from sending, only the stalled request looks slow.
    let stats = uncorrected.summary();
    assert_eq!(stats.counts().ok, REQUESTS);
    let expected = service_times(&uncorrected_served);
    for percent in [50.0, 95.0, 100.0] {
        assert_latency(stats.percentile(percent), percentile(&expected, percent));
    }
    assert!(percentile(&expected, 95.0) < STALL / 2);
}

#[tokio::test(flavor = "multi_thread")]
async fn enough_virtual_users_keep_the_rate_during_stalls() {
    let _alone = ONE_AT_A_TIME.lock().await;
    let model = LoadModel::FixedRate {
        rps: 200,
        max_vus: 40,
    };
    let (result, served) = run(LoadConfig::new(model, Duration::from_secs(2))).await;
    let stats = result.summary();
    assert_eq!(stats.counts().ok, 400);
    assert_eq!(result.elapsed, Duration::from_secs(2));
    assert_eq!(result.warnings, [""; 0]);
    // Exactly 2% stall and nobody else has to wait for them.
    let expected = service_times(&served);
    for percent in [50.0, 97.5, 98.5] {
        assert_latency(stats.percentile(percent), percentile(&expected, percent));
    }
    assert!(percentile(&expected, 97.5) < STALL / 2);
}

#[tokio::test(flavor = "multi_thread")]
async fn fixed_concurrency_sends_back_to_back() {
    let _alone = ONE_AT_A_TIME.lock().await;
    const VUS: u32 = 10;
    let model = LoadModel::FixedConcurrency { vus: VUS as usize };
    let warmup = Duration::from_millis(500);
    let config = LoadConfig {
        warmup,
        ..LoadConfig::new(model, Duration::from_secs(2))
    };
    let (result, served) = run(config).await;
    let start = served.iter().map(|s| s.received).min().unwrap();
    let end = start + Duration::from_millis(2500);

    // The server always has a request of nearly every user.
    let busy: Duration = served
        .iter()
        .map(|s| s.replied.min(end).saturating_duration_since(s.received))
        .sum();
    let share = busy.as_secs_f64() / ((end - start) * VUS).as_secs_f64();
    assert!((0.8..=1.0).contains(&share), "{share}");

    let slowest = percentile(&service_times(&served), 100.0);
    // A request of each user can be on either side of the start and the end.
    let stats = result.summary();
    let measured: Vec<_> = served
        .into_iter()
        .filter(|s| (start + warmup..end).contains(&s.received))
        .collect();
    let sent = stats.counts().ok;
    assert!(
        sent.abs_diff(measured.len() as u64) <= 2 * u64::from(VUS),
        "{sent} instead of {}",
        measured.len()
    );
    // The slowest request of all can be one that was not measured.
    let max = stats.max().unwrap();
    assert!(max + Duration::from_millis(1) >= STALL, "{max:?}");
    assert!(
        max <= slowest + tolerance(slowest),
        "{max:?} instead of {slowest:?}"
    );
}
