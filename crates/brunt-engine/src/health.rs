use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant};

use tokio::runtime::Handle;

use crate::timer::Timer;

/// Pause between checks of how late the runtime wakes up a sleeping task.
const PROBE_INTERVAL: Duration = Duration::from_millis(20);
/// Delay that a healthy runtime rarely exceeds. Timers alone are up to about
/// 2 ms late.
const LATE: Duration = Duration::from_millis(10);
/// Share of late wake-ups from which measured latencies are not trustworthy.
const MAX_LATE_SHARE: f64 = 0.05;
/// Share of time the runtime's threads may be busy.
const MAX_BUSY_SHARE: f64 = 0.9;

/// Watches whether the load generator itself keeps up.
#[derive(Debug, Default)]
pub(crate) struct Health {
    probes: AtomicU64,
    late: AtomicU64,
    /// Share of time the runtime's threads were busy, as the bits of an `f64`.
    busy: AtomicU64,
}

impl Health {
    /// Updates the measurements until cancelled.
    pub async fn watch(&self, timer: &Timer) {
        let started = Instant::now();
        let busy_before = busy_time();
        loop {
            let asleep = Instant::now();
            timer.sleep_until(asleep + PROBE_INTERVAL).await;
            if asleep.elapsed() > PROBE_INTERVAL + LATE {
                self.late.fetch_add(1, Ordering::Relaxed);
            }
            self.probes.fetch_add(1, Ordering::Relaxed);

            let threads = Handle::current().metrics().num_workers();
            let available = started.elapsed().as_secs_f64() * threads as f64;
            let busy = busy_time().saturating_sub(busy_before).as_secs_f64();
            self.busy
                .store((busy / available).to_bits(), Ordering::Relaxed);
        }
    }

    /// Explains why this machine limited the test, if it did.
    pub fn bottleneck(&self) -> Option<String> {
        let probes = self.probes.load(Ordering::Relaxed);
        let late = self.late.load(Ordering::Relaxed) as f64 / probes.max(1) as f64;
        let busy = f64::from_bits(self.busy.load(Ordering::Relaxed));
        let symptom = if busy > MAX_BUSY_SHARE {
            format!("its threads were busy {:.0}% of the time", busy * 100.0)
        } else if late > MAX_LATE_SHARE {
            let millis = LATE.as_millis();
            let share = late * 100.0;
            format!("{share:.0}% of its timers were more than {millis} ms late")
        } else {
            return None;
        };
        Some(format!(
            "the load generator could not keep up: {symptom}. Latencies include its own \
             delays, so lower the load or use a faster machine"
        ))
    }
}

/// Time all threads of the current runtime have spent working.
fn busy_time() -> Duration {
    let metrics = Handle::current().metrics();
    (0..metrics.num_workers())
        .map(|worker| metrics.worker_total_busy_duration(worker))
        .sum()
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Watches while another task blocks its thread for `work` at a time.
    async fn bottleneck_with(work: Duration, pause: Duration) -> Option<String> {
        let hog = tokio::spawn(async move {
            loop {
                std::thread::sleep(work);
                if pause.is_zero() {
                    tokio::task::yield_now().await;
                } else {
                    tokio::time::sleep(pause).await;
                }
            }
        });
        let health = Health::default();
        let _ = tokio::time::timeout(Duration::from_millis(600), health.watch(&Timer::new())).await;
        hog.abort();
        health.bottleneck()
    }

    #[tokio::test]
    async fn notices_busy_threads() {
        let found = bottleneck_with(Duration::from_millis(5), Duration::ZERO).await;
        assert!(
            found.as_ref().is_some_and(|text| text.contains("busy")),
            "{found:?}"
        );
    }

    #[tokio::test]
    async fn notices_late_timers() {
        let found = bottleneck_with(Duration::from_millis(60), Duration::from_millis(30)).await;
        assert!(
            found.as_ref().is_some_and(|text| text.contains("late")),
            "{found:?}"
        );
    }
}
