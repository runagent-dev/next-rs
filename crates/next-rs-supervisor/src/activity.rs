//! Who uses the worker, and since when nobody does.

use std::sync::{Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use tokio::sync::Notify;
use tokio::time::Instant;

struct Counts {
    /// The requests that wait for a worker or have one, until the end of their answer.
    active: u64,
    /// All requests so far.
    total: u64,
    /// The generation of the worker that serves.
    current: u64,
    /// Whether it has unfinished `waitUntil` work.
    background: bool,
    /// When the last request or background work ended, or the worker started.
    since: Instant,
}

pub struct Activity {
    counts: Mutex<Counts>,
    /// The last user is gone.
    quiet: Notify,
}

impl Activity {
    pub fn new() -> Self {
        Self {
            counts: Mutex::new(Counts {
                active: 0,
                total: 0,
                current: 0,
                background: false,
                since: Instant::now(),
            }),
            quiet: Notify::new(),
        }
    }

    fn lock(&self) -> MutexGuard<'_, Counts> {
        self.counts.lock().unwrap_or_else(PoisonError::into_inner)
    }

    pub fn begin(&self) {
        let mut counts = self.lock();
        counts.active += 1;
        counts.total += 1;
    }

    pub fn end(&self) {
        let mut counts = self.lock();
        counts.active -= 1;
        counts.since = Instant::now();
        self.quiet.notify_one();
    }

    /// The worker of this generation has background work now, or has finished it. One that was replaced
    /// says nothing about its successor.
    pub fn background(&self, generation: u64, has_work: bool) {
        let mut counts = self.lock();
        if generation != counts.current {
            return;
        }
        counts.background = has_work;
        if !has_work {
            counts.since = Instant::now();
            self.quiet.notify_one();
        }
    }

    /// A new worker begins, before its first message.
    pub fn started(&self, generation: u64) {
        let mut counts = self.lock();
        counts.current = generation;
        counts.background = false;
        counts.since = Instant::now();
    }

    /// Since when nobody uses the worker. `None` while somebody does.
    fn idle_since(&self) -> Option<Instant> {
        let counts = self.lock();
        (counts.active == 0 && !counts.background).then_some(counts.since)
    }

    /// Whether nobody used the worker for this long.
    pub fn is_idle(&self, time: Duration) -> bool {
        self.idle_since().is_some_and(|at| at.elapsed() >= time)
    }

    /// Waits until nobody used the worker for this long. A request can come right after.
    pub async fn idle(&self, time: Duration) {
        loop {
            match self.idle_since() {
                Some(at) if at.elapsed() >= time => return,
                Some(at) => tokio::time::sleep(time.saturating_sub(at.elapsed())).await,
                None => self.quiet.notified().await,
            }
        }
    }

    /// The requests now, and all so far.
    pub fn requests(&self) -> (u64, u64) {
        let counts = self.lock();
        (counts.active, counts.total)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokio::time::{advance, timeout};

    const MINUTE: Duration = Duration::from_mins(1);

    /// How long it takes until the worker may sleep.
    async fn wait(activity: &Activity) -> Option<Duration> {
        let from = Instant::now();
        let slept = timeout(MINUTE * 60, activity.idle(MINUTE)).await;
        slept.ok().map(|()| from.elapsed())
    }

    #[tokio::test(start_paused = true)]
    async fn app_2_the_idle_time_starts_after_the_last_answer() {
        let activity = Activity::new();
        assert_eq!(wait(&activity).await, Some(MINUTE));
        activity.begin();
        activity.begin();
        activity.end();
        // One answer is still open, for example a stream of events.
        assert_eq!(wait(&activity).await, None);
        activity.end();
        advance(MINUTE / 2).await;
        activity.begin();
        activity.end();
        assert_eq!(wait(&activity).await, Some(MINUTE));
        assert!(activity.is_idle(MINUTE));
        activity.begin();
        assert!(!activity.is_idle(MINUTE));
        assert_eq!(activity.requests(), (1, 4));
    }

    #[tokio::test(start_paused = true)]
    async fn app_2_background_work_keeps_only_its_own_worker_awake() {
        let activity = Activity::new();
        activity.started(1);
        activity.background(1, true);
        assert_eq!(wait(&activity).await, None);
        activity.background(1, false);
        assert_eq!(wait(&activity).await, Some(MINUTE));
        // The first worker crashed in the middle of its work.
        activity.background(1, true);
        activity.started(2);
        activity.background(2, true);
        activity.background(1, false);
        assert_eq!(wait(&activity).await, None);
        // The one that was replaced finishes some work of its own.
        activity.background(1, true);
        activity.background(1, false);
        assert_eq!(wait(&activity).await, None);
        activity.background(2, false);
        assert_eq!(wait(&activity).await, Some(MINUTE));
    }
}
