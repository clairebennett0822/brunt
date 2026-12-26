//! Compares results with the latencies a server is known to have.

mod support;

use std::time::Duration;

use brunt_engine::{LoadConfig, LoadModel, LoadResult, LoadTest};
use support::server::{Received, Reply};
use support::{plan, start_server};
use tokio::sync::Mutex;

const BASELINE: Duration = Duration::from_millis(20);
const STALL: Duration = Duration::from_secs(1);
/// One request in this many stalls.
const STALL_EVERY: usize = 50;

fn stalling(request: Received) -> Reply {
    Reply::after(service_time(request.index))
}

fn service_time(index: usize) -> Duration {
    // Not the very first one, so that connecting does not add to a stall.
    if index % STALL_EVERY == STALL_EVERY / 2 {
        STALL
    } else {
        BASELINE
    }
}

async fn run(config: LoadConfig) -> LoadResult {
    let url = start_server(stalling).await;
    let test = LoadTest::new(plan(&url, &[], &[("/", "")]), config).unwrap();
    test.start().finish().await.unwrap()
}

/// Allows for timers that fire late, on both sides, but never early.
#[track_caller]
fn assert_latency(actual: Option<Duration>, expected: Duration) {
    let actual = actual.unwrap();
    let tolerance = Duration::from_millis(15) + expected / 10;
    assert!(
        actual + Duration::from_millis(1) >= expected && actual <= expected + tolerance,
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
    const RPS: u64 = 20;
    // Enough to catch up after the first stall and to end before the second.
    const REQUESTS: u64 = 75;
    let interval = Duration::from_secs(1) / RPS as u32;
    let mut expected = Vec::new();
    let mut free_at = Duration::ZERO;
    for index in 0..REQUESTS as usize {
        let due = interval * index as u32;
        free_at = free_at.max(due) + service_time(index);
        expected.push(free_at - due);
    }
    expected.sort();
    let expected_percentile =
        |percent: usize| expected[(expected.len() * percent).div_ceil(100) - 1];

    let model = LoadModel::FixedRate {
        rps: RPS,
        max_vus: 1,
    };
    let duration = interval * REQUESTS as u32;
    let corrected = LoadConfig::new(model, duration);
    let uncorrected = LoadConfig {
        correct_coordinated_omission: false,
        ..corrected.clone()
    };
    let (corrected, uncorrected) = tokio::join!(run(corrected), run(uncorrected));

    let stats = corrected.summary();
    assert_eq!(stats.counts().ok, REQUESTS);
    assert_eq!(stats.counts().failed, 0);
    assert_eq!(corrected.warnings, [""; 0]);
    for percent in [25, 50, 75, 90, 95, 99] {
        let actual = stats.percentile(percent as f64);
        assert_latency(actual, expected_percentile(percent));
    }
    assert!(expected_percentile(90) > STALL / 2);

    // Timed from sending, only the stalled request looks slow.
    let stats = uncorrected.summary();
    assert_eq!(stats.counts().ok, REQUESTS);
    assert_latency(stats.percentile(95.0), BASELINE);
    assert_latency(stats.max(), STALL);
}

#[tokio::test(flavor = "multi_thread")]
async fn enough_virtual_users_keep_the_rate_during_stalls() {
    let _alone = ONE_AT_A_TIME.lock().await;
    let model = LoadModel::FixedRate {
        rps: 200,
        max_vus: 40,
    };
    let result = run(LoadConfig::new(model, Duration::from_secs(2))).await;
    let stats = result.summary();
    assert_eq!(stats.counts().ok, 400);
    assert_eq!(result.elapsed, Duration::from_secs(2));
    assert_eq!(result.warnings, [""; 0]);
    // Exactly 2% stall and nobody else has to wait for them.
    assert_latency(stats.percentile(50.0), BASELINE);
    assert_latency(stats.percentile(97.5), BASELINE);
    assert_latency(stats.percentile(98.5), STALL);
}

#[tokio::test(flavor = "multi_thread")]
async fn fixed_concurrency_sends_back_to_back() {
    let _alone = ONE_AT_A_TIME.lock().await;
    let model = LoadModel::FixedConcurrency { vus: 10 };
    let config = LoadConfig {
        warmup: Duration::from_millis(500),
        ..LoadConfig::new(model, Duration::from_secs(2))
    };
    let result = run(config).await;
    let stats = result.summary();
    assert_latency(stats.percentile(50.0), BASELINE);
    assert_latency(stats.max(), STALL);
    // Each request takes 39.6 ms on average, so 10 users send about 505.
    let sent = stats.counts().ok;
    assert!((380..=580).contains(&sent), "{sent}");
}
