use std::cmp::Reverse;
use std::collections::BinaryHeap;
use std::sync::mpsc::{self, Receiver, Sender, TryRecvError};
use std::thread;
use std::time::{Duration, Instant};

use tokio::sync::oneshot;

/// How often the timer thread looks for tasks to wake up.
const TICK: Duration = Duration::from_millis(1);

/// Wakes up tasks to within about 2 ms on every platform.
///
/// Tokio's timers are up to 16 ms late on Windows, where most ways to wait only
/// notice the time when the system clock ticks. Requests would then be sent in
/// bursts. [`thread::sleep`] is precise there, so a thread does the waiting.
#[derive(Debug)]
pub(crate) struct Timer {
    /// Wake-ups for the timer thread, or `None` to use Tokio's timers.
    wake_ups: Option<Sender<WakeUp>>,
}

#[derive(Debug)]
struct WakeUp {
    at: Instant,
    task: oneshot::Sender<()>,
}

impl Timer {
    pub fn new() -> Self {
        if cfg!(windows) {
            Self::with_thread()
        } else {
            Self { wake_ups: None }
        }
    }

    fn with_thread() -> Self {
        let (sender, receiver) = mpsc::channel();
        // Without the thread, Tokio's timers still work, only less precisely.
        let started = thread::Builder::new()
            .name("brunt-timer".into())
            .spawn(move || wake_tasks(&receiver));
        Self {
            wake_ups: started.is_ok().then_some(sender),
        }
    }

    pub async fn sleep_until(&self, at: Instant) {
        if let Some(wake_ups) = &self.wake_ups {
            let (task, woken) = oneshot::channel();
            if wake_ups.send(WakeUp { at, task }).is_ok() && woken.await.is_ok() {
                return;
            }
        }
        tokio::time::sleep_until(at.into()).await;
    }
}

/// Runs until the [`Timer`] is dropped.
fn wake_tasks(wake_ups: &Receiver<WakeUp>) {
    let mut waiting = BinaryHeap::new();
    loop {
        if waiting.is_empty() {
            match wake_ups.recv() {
                Ok(wake_up) => waiting.push(Reverse(wake_up)),
                Err(_) => return,
            }
        }
        loop {
            match wake_ups.try_recv() {
                Ok(wake_up) => waiting.push(Reverse(wake_up)),
                Err(TryRecvError::Empty) => break,
                Err(TryRecvError::Disconnected) => return,
            }
        }
        let now = Instant::now();
        while let Some(Reverse(next)) = waiting.peek() {
            if next.at > now {
                // Not longer than a tick, because an earlier one can arrive.
                thread::sleep(TICK.min(next.at - now));
                break;
            }
            if let Some(Reverse(due)) = waiting.pop() {
                // Fails if the task no longer waits.
                let _ = due.task.send(());
            }
        }
    }
}

impl Ord for WakeUp {
    fn cmp(&self, other: &Self) -> std::cmp::Ordering {
        self.at.cmp(&other.at)
    }
}

impl PartialOrd for WakeUp {
    fn partial_cmp(&self, other: &Self) -> Option<std::cmp::Ordering> {
        Some(self.cmp(other))
    }
}

impl PartialEq for WakeUp {
    fn eq(&self, other: &Self) -> bool {
        self.at == other.at
    }
}

impl Eq for WakeUp {}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use super::*;

    #[tokio::test]
    async fn the_thread_wakes_tasks_in_time() {
        let timer = Arc::new(Timer::with_thread());
        assert!(timer.wake_ups.is_some());
        // A busy machine can take long to start the thread.
        timer.sleep_until(Instant::now()).await;
        // Only Windows uses the thread, and there it must beat Tokio's timers,
        // whose median is about 8 ms. Some virtual machines with macOS always
        // sleep about 5 ms too long.
        let limit = Duration::from_millis(if cfg!(windows) { 5 } else { 15 });
        let mut medians = Vec::new();
        // A busy machine can be late too, but not always.
        for _ in 0..10 {
            let median = median_delay(&timer).await;
            if median < limit {
                return;
            }
            medians.push(median);
        }
        panic!("{medians:?}");
    }

    async fn median_delay(timer: &Arc<Timer>) -> Duration {
        let start = Instant::now();
        // The later ones are registered first.
        let tasks: Vec<_> = (0..50)
            .rev()
            .map(|index| {
                let timer = Arc::clone(timer);
                let at = start + Duration::from_millis(3 * index);
                tokio::spawn(async move {
                    timer.sleep_until(at).await;
                    Instant::now().checked_duration_since(at)
                })
            })
            .collect();
        let mut delays = Vec::new();
        for task in tasks {
            delays.push(task.await.unwrap().expect("woken too early"));
        }
        delays.sort();
        delays[25]
    }
}
