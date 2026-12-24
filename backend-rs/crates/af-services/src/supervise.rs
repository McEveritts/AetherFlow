//! Keeps background workers running after a crash.

use futures::FutureExt as _;
use std::future::Future;
use std::panic::AssertUnwindSafe;
use std::time::{Duration, Instant};
use tokio::task::JoinHandle;

const FIRST_BACKOFF: Duration = Duration::from_secs(1);
const MAX_BACKOFF: Duration = Duration::from_secs(5 * 60);
/// A worker that ran this long before it crashed starts again with [`FIRST_BACKOFF`].
const STABLE_AFTER: Duration = Duration::from_secs(10 * 60);

fn next_backoff(previous: Option<Duration>, ran_for: Duration) -> Duration {
    match previous {
        Some(backoff) if ran_for < STABLE_AFTER => (backoff * 2).min(MAX_BACKOFF),
        _ => FIRST_BACKOFF,
    }
}

/// Spawns a background worker and starts it again whenever it panics, waiting longer after each
/// crash in a row. A worker that returns is finished and is not started again.
///
/// `worker` is called for every start, so the worker's own setup runs again too. The panic hook
/// has already printed the message and the source line when the crash is logged here.
pub fn spawn_supervised<F, Fut>(name: &'static str, mut worker: F) -> JoinHandle<()>
where
    F: FnMut() -> Fut + Send + 'static,
    Fut: Future<Output = ()> + Send + 'static,
{
    tokio::spawn(async move {
        let mut previous = None;
        loop {
            let started = Instant::now();
            // Not a task of its own: aborting the supervisor has to stop the worker as well.
            let run = AssertUnwindSafe(async { worker().await });
            if run.catch_unwind().await.is_ok() {
                return;
            }
            let backoff = next_backoff(previous, started.elapsed());
            tracing::error!(
                worker = name,
                restart_in_secs = backoff.as_secs(),
                "background worker crashed; restarting it"
            );
            tokio::time::sleep(backoff).await;
            previous = Some(backoff);
        }
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::Arc;

    #[test]
    fn delays_grow_up_to_a_limit_and_start_over_after_a_stable_run() {
        let mut previous = None;
        let delays: Vec<u64> = (0..11)
            .map(|_| {
                let backoff = next_backoff(previous, Duration::from_secs(1));
                previous = Some(backoff);
                backoff.as_secs()
            })
            .collect();
        assert_eq!(delays, [1, 2, 4, 8, 16, 32, 64, 128, 256, 300, 300]);
        assert_eq!(next_backoff(previous, STABLE_AFTER), FIRST_BACKOFF);
    }

    #[tokio::test]
    async fn a_crashed_worker_is_started_again_until_it_finishes() {
        let starts = Arc::new(AtomicUsize::new(0));
        let count = Arc::clone(&starts);
        let worker = spawn_supervised("test", move || {
            // The first start crashes before there is a future, the second one after an await.
            let start = count.fetch_add(1, Ordering::SeqCst);
            assert_ne!(start, 0, "injected crash");
            async move {
                tokio::task::yield_now().await;
                assert_ne!(start, 1, "injected crash");
            }
        });
        worker.await.unwrap();
        assert_eq!(starts.load(Ordering::SeqCst), 3);
    }

    #[tokio::test]
    async fn aborting_the_supervisor_stops_the_worker() {
        struct Running(Arc<AtomicUsize>);
        impl Drop for Running {
            fn drop(&mut self) {
                self.0.fetch_sub(1, Ordering::SeqCst);
            }
        }
        let running = Arc::new(AtomicUsize::new(0));
        let count = Arc::clone(&running);
        let worker = spawn_supervised("test", move || {
            count.fetch_add(1, Ordering::SeqCst);
            let running = Running(Arc::clone(&count));
            async move {
                let _running = running;
                std::future::pending().await
            }
        });
        while running.load(Ordering::SeqCst) == 0 {
            tokio::task::yield_now().await;
        }
        worker.abort();
        assert!(worker.await.unwrap_err().is_cancelled());
        assert_eq!(running.load(Ordering::SeqCst), 0);
    }
}
