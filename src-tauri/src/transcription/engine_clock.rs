//! Engine time for one transcription request. A request's watchdog budget runs
//! only while it holds the local engine, never while it queues for one: the
//! engine locks (the local-model gate, the GPU sidecar process, the Parakeet
//! slots) wrap their waits in [`queue`], which pauses the clock of the request
//! that is waiting.
//!
//! The clock reaches the locks as a task-local set by the executor, so lock
//! sites shared with callers outside a request (preload, the LAN server) stay
//! unchanged and simply have no clock.

use std::future::Future;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;
use std::time::Duration;
use tokio::sync::watch;

tokio::task_local! {
    static CURRENT: EngineClock;
}

/// Counts the engine locks this request is waiting on.
#[derive(Clone)]
pub(crate) struct EngineClock {
    queued: Arc<watch::Sender<usize>>,
    pauses_while_queued: bool,
}

impl Default for EngineClock {
    fn default() -> Self {
        Self::new()
    }
}

impl EngineClock {
    pub(crate) fn new() -> Self {
        Self {
            queued: Arc::new(watch::Sender::new(0)),
            pauses_while_queued: true,
        }
    }

    /// For a request whose wait nobody sees or can cancel: queue time counts
    /// against its budget and engine admission keeps its own bound.
    pub(crate) fn counting_queue_time() -> Self {
        Self {
            pauses_while_queued: false,
            ..Self::new()
        }
    }

    pub(crate) fn pauses_while_queued(&self) -> bool {
        self.pauses_while_queued
    }

    pub(crate) fn is_queued(&self) -> bool {
        *self.queued.borrow() > 0
    }

    /// Runs `work` with this clock as the one engine locks report to.
    pub(crate) fn scope<F: Future>(
        &self,
        work: F,
    ) -> tokio::task::futures::TaskLocalFuture<EngineClock, F> {
        CURRENT.scope(self.clone(), work)
    }

    fn enter_queue(&self) -> Option<QueueMark> {
        if !self.pauses_while_queued {
            return None;
        }
        self.queued.send_modify(|count| *count += 1);
        Some(QueueMark(self.clone()))
    }

    /// Completes once `budget` of engine time has passed: time spent queued for
    /// an engine does not count.
    pub(crate) async fn elapse(&self, budget: Duration) {
        let mut queued = self.queued.subscribe();
        let mut remaining = budget;
        loop {
            let _ = queued.wait_for(|count| *count == 0).await;
            let started = tokio::time::Instant::now();
            tokio::select! {
                () = tokio::time::sleep(remaining) => return,
                _ = queued.wait_for(|count| *count > 0) => {
                    remaining = remaining.saturating_sub(started.elapsed());
                }
            }
        }
    }

    /// Completes once one wait for an engine has lasted `threshold`.
    pub(crate) async fn queued_for(&self, threshold: Duration) {
        let mut queued = self.queued.subscribe();
        loop {
            let _ = queued.wait_for(|count| *count > 0).await;
            tokio::select! {
                () = tokio::time::sleep(threshold) => {
                    if self.is_queued() {
                        return;
                    }
                }
                _ = queued.wait_for(|count| *count == 0) => {}
            }
        }
    }

    /// Completes when the request is no longer waiting for an engine.
    pub(crate) async fn admitted(&self) {
        let _ = self.queued.subscribe().wait_for(|count| *count == 0).await;
    }
}

struct QueueMark(EngineClock);

impl Drop for QueueMark {
    fn drop(&mut self) {
        self.0.queued.send_modify(|count| *count -= 1);
    }
}

/// The clock of the request running on this task, if any.
pub(crate) fn current() -> Option<EngineClock> {
    CURRENT.try_with(Clone::clone).ok()
}

/// Waits for an engine lock with the current request's clock paused.
pub(crate) async fn queue<F: Future>(lock: F) -> F::Output {
    let _mark = CURRENT.try_with(EngineClock::enter_queue).ok().flatten();
    lock.await
}

/// [`queue`] for a lock taken on a blocking thread.
#[cfg_attr(
    not(all(target_os = "windows", target_arch = "x86_64")),
    allow(dead_code)
)]
pub(crate) fn queue_blocking<T>(clock: Option<&EngineClock>, lock: impl FnOnce() -> T) -> T {
    let _mark = clock.and_then(EngineClock::enter_queue);
    lock()
}

static FILE_TRANSCRIPTIONS: AtomicUsize = AtomicUsize::new(0);

/// Marks a file transcription as running on a local engine, so a dictation
/// queued behind it can say what it is waiting for.
pub(crate) struct FileTranscriptionMark(());

impl FileTranscriptionMark {
    pub(crate) fn enter() -> Self {
        FILE_TRANSCRIPTIONS.fetch_add(1, Ordering::SeqCst);
        Self(())
    }
}

impl Drop for FileTranscriptionMark {
    fn drop(&mut self) {
        FILE_TRANSCRIPTIONS.fetch_sub(1, Ordering::SeqCst);
    }
}

/// What a queued dictation is waiting behind.
#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Serialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum EngineHolder {
    FileTranscription,
    Model,
}

pub(crate) fn engine_holder() -> EngineHolder {
    if FILE_TRANSCRIPTIONS.load(Ordering::SeqCst) > 0 {
        EngineHolder::FileTranscription
    } else {
        EngineHolder::Model
    }
}

/// While the request waits for an engine longer than `threshold`, reports what
/// it waits behind; reports `None` once it gets the engine.
pub(crate) async fn report_waits(
    clock: EngineClock,
    threshold: Duration,
    holder: impl Fn() -> EngineHolder,
    mut report: impl FnMut(Option<EngineHolder>),
) {
    loop {
        clock.queued_for(threshold).await;
        report(Some(holder()));
        clock.admitted().await;
        report(None);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Mutex;

    #[tokio::test(start_paused = true)]
    async fn queued_time_does_not_count_against_the_budget() {
        let clock = EngineClock::new();
        let gate = Arc::new(tokio::sync::Mutex::new(()));
        let held = gate.clone().lock_owned().await;
        let elapsed = tokio::spawn({
            let clock = clock.clone();
            async move {
                let started = tokio::time::Instant::now();
                clock.elapse(Duration::from_secs(10)).await;
                started.elapsed()
            }
        });
        let waiter = tokio::spawn({
            let observed = clock.clone();
            let gate = gate.clone();
            clock.scope(async move {
                tokio::time::sleep(Duration::from_secs(2)).await;
                let _guard = queue(gate.lock()).await;
                assert!(!observed.is_queued());
            })
        });
        tokio::time::sleep(Duration::from_secs(60)).await;
        drop(held);
        waiter.await.unwrap();
        assert_eq!(elapsed.await.unwrap(), Duration::from_secs(68));
    }

    #[tokio::test(start_paused = true)]
    async fn a_wait_nobody_sees_still_counts_against_the_budget() {
        let clock = EngineClock::counting_queue_time();
        let gate = Arc::new(tokio::sync::Mutex::new(()));
        let held = gate.clone().lock_owned().await;
        let waiter = tokio::spawn(clock.scope({
            let gate = gate.clone();
            async move {
                let _guard = queue(gate.lock()).await;
            }
        }));
        let started = tokio::time::Instant::now();
        clock.elapse(Duration::from_secs(10)).await;
        assert_eq!(started.elapsed(), Duration::from_secs(10));
        assert!(!clock.is_queued());
        drop(held);
        waiter.await.unwrap();
    }

    #[tokio::test(start_paused = true)]
    async fn a_wait_is_reported_after_the_threshold_and_cleared_on_admission() {
        let clock = EngineClock::new();
        let reports = Arc::new(Mutex::new(Vec::new()));
        let reporter = tokio::spawn(report_waits(
            clock.clone(),
            Duration::from_secs(1),
            || EngineHolder::FileTranscription,
            {
                let reports = reports.clone();
                move |holder| reports.lock().unwrap().push(holder)
            },
        ));
        let short = clock.enter_queue().unwrap();
        tokio::time::sleep(Duration::from_millis(900)).await;
        drop(short);
        tokio::time::sleep(Duration::from_secs(5)).await;
        assert!(reports.lock().unwrap().is_empty());

        let long = clock.enter_queue().unwrap();
        tokio::time::sleep(Duration::from_millis(999)).await;
        assert!(reports.lock().unwrap().is_empty());
        tokio::time::sleep(Duration::from_millis(2)).await;
        assert_eq!(
            *reports.lock().unwrap(),
            vec![Some(EngineHolder::FileTranscription)]
        );
        drop(long);
        tokio::time::sleep(Duration::from_millis(1)).await;
        assert_eq!(
            *reports.lock().unwrap(),
            vec![Some(EngineHolder::FileTranscription), None]
        );
        reporter.abort();
    }

    #[tokio::test]
    async fn a_lock_outside_a_request_has_no_clock() {
        let gate = tokio::sync::Mutex::new(());
        let _guard = queue(gate.lock()).await;
        assert!(current().is_none());
    }
}
