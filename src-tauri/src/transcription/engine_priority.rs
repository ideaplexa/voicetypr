//! One priority lock in front of every local engine (Whisper on Vulkan or the
//! CPU, Parakeet on ONNX or the macOS sidecar). A dictation waiting for it is
//! admitted ahead of a file upload, which takes it one window at a time (see
//! `upload_windows`), so a dictation waits at most for the window in progress.
//!
//! Lock order: this lock, then `LOCAL_MODEL_GATE` and the engines' own locks.
//! The internal mutex is never held across an await, a log line or an event.

use std::sync::{Arc, Condvar, Mutex, MutexGuard};
use std::time::{Duration, Instant};

/// What holds or waits for the engine.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum EngineUse {
    /// A dictation, a LAN client's request, or any other single run.
    Dictation,
    /// One window of a file upload.
    UploadWindow,
    /// One live-preview pass, which only ever takes a free engine.
    Preview,
}

impl EngineUse {
    fn label(self) -> &'static str {
        match self {
            Self::Dictation => "dictation",
            Self::UploadWindow => "upload_window",
            Self::Preview => "preview",
        }
    }
}

#[derive(Default)]
struct State {
    holder: Option<EngineUse>,
    dictations_waiting: usize,
}

impl State {
    fn admits(&self, kind: EngineUse) -> bool {
        self.holder.is_none() && (kind == EngineUse::Dictation || self.dictations_waiting == 0)
    }
}

pub(crate) struct EnginePriority {
    state: Mutex<State>,
    blocking: Condvar,
    waiting: tokio::sync::Notify,
}

/// The lock every local engine run takes.
pub(crate) static ENGINE: EnginePriority = EnginePriority::new();

const CANCEL_POLL: Duration = Duration::from_millis(50);

tokio::task_local! {
    static HELD: Arc<EngineTurn<'static>>;
}

/// The turn the request on this task holds, for a blocking engine worker to
/// keep: a worker that outlives a hard timeout keeps the engine held until its
/// native decode really ends, so no other run is admitted beside it.
pub(crate) fn held() -> Option<Arc<EngineTurn<'static>>> {
    HELD.try_with(Clone::clone).ok()
}

/// Runs \`work\` holding \`turn\`; blocking workers it starts may keep the turn
/// (see [\`held\`]) after \`work\` is dropped.
pub(crate) async fn holding<F: std::future::Future>(
    turn: EngineTurn<'static>,
    work: F,
) -> F::Output {
    HELD.scope(Arc::new(turn), work).await
}

/// The engine is held until this drops.
#[must_use]
pub(crate) struct EngineTurn<'a> {
    lock: &'a EnginePriority,
}

impl Drop for EngineTurn<'_> {
    fn drop(&mut self) {
        self.lock.state().holder = None;
        self.lock.wake();
    }
}

/// A dictation counted as waiting until it is admitted or gives up.
struct DictationWaiting<'a> {
    lock: &'a EnginePriority,
    counted: bool,
}

impl DictationWaiting<'_> {
    fn admitted(&mut self, state: &mut State) {
        if std::mem::take(&mut self.counted) {
            state.dictations_waiting -= 1;
        }
    }
}

impl Drop for DictationWaiting<'_> {
    fn drop(&mut self) {
        if self.counted {
            self.lock.state().dictations_waiting -= 1;
            // An upload window held back only by this dictation may go now.
            self.lock.wake();
        }
    }
}

impl EnginePriority {
    pub(crate) const fn new() -> Self {
        Self {
            state: Mutex::new(State {
                holder: None,
                dictations_waiting: 0,
            }),
            blocking: Condvar::new(),
            waiting: tokio::sync::Notify::const_new(),
        }
    }

    fn state(&self) -> MutexGuard<'_, State> {
        self.state
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    fn wake(&self) {
        self.blocking.notify_all();
        self.waiting.notify_waiters();
        crate::runtime_pressure::activity_changed();
    }

    fn register(&self, kind: EngineUse) -> DictationWaiting<'_> {
        let counted = kind == EngineUse::Dictation;
        if counted {
            self.state().dictations_waiting += 1;
        }
        DictationWaiting {
            lock: self,
            counted,
        }
    }

    /// Whether a dictation holds the engine or waits for it.
    pub(crate) fn dictation_pending(&self) -> bool {
        let state = self.state();
        state.holder == Some(EngineUse::Dictation) || state.dictations_waiting > 0
    }

    /// Takes the engine for `kind`, waiting while it is busy; `None` once
    /// `should_cancel` reports true. The wait pauses the request's engine clock.
    pub(crate) async fn acquire(
        &self,
        kind: EngineUse,
        should_cancel: impl Fn() -> bool,
    ) -> Option<EngineTurn<'_>> {
        let started = Instant::now();
        let mut behind = None;
        let turn = crate::transcription::engine_clock::queue(async {
            let mut waiting = self.register(kind);
            loop {
                let woken = self.waiting.notified();
                tokio::pin!(woken);
                woken.as_mut().enable();
                {
                    let mut state = self.state();
                    if state.admits(kind) {
                        waiting.admitted(&mut state);
                        state.holder = Some(kind);
                        return Some(EngineTurn { lock: self });
                    }
                    behind = behind.or(state.holder);
                }
                if should_cancel() {
                    return None;
                }
                tokio::select! {
                    () = woken => {}
                    () = tokio::time::sleep(CANCEL_POLL) => {}
                }
            }
        })
        .await?;
        log_admitted(kind, started.elapsed(), behind);
        Some(turn)
    }

    /// A hotkey may arrive during an idle eviction. Wait for release without
    /// queueing ahead of a dictation. Capture stop wins a simultaneous release.
    pub(crate) async fn prefetch_turn(
        &self,
        interrupt: &crate::audio::recorder::CaptureInterrupt,
    ) -> Option<EngineTurn<'_>> {
        loop {
            let released = self.waiting.notified();
            tokio::pin!(released);
            released.as_mut().enable();
            if interrupt.is_interrupted() {
                return None;
            }
            if let Some(turn) = self.try_acquire_preview() {
                return Some(turn);
            }
            tokio::select! {
                () = interrupt.wait() => return None,
                () = released => {}
            }
        }
    }

    /// Takes a free engine for one preview pass; `None` while it is held or a
    /// dictation waits. Never waits and never logs: it runs about once a second.
    /// The holder must stop once [`Self::dictation_pending`] turns true.
    pub(crate) fn try_acquire_preview(&self) -> Option<EngineTurn<'_>> {
        let mut state = self.state();
        if !state.admits(EngineUse::Preview) {
            return None;
        }
        state.holder = Some(EngineUse::Preview);
        Some(EngineTurn { lock: self })
    }

    /// [`Self::acquire`] for a caller on a blocking thread, which waits until
    /// the engine is free.
    pub(crate) fn acquire_blocking(&self, kind: EngineUse) -> EngineTurn<'_> {
        let started = Instant::now();
        let mut behind = None;
        let mut waiting = self.register(kind);
        let mut state = self.state();
        while !state.admits(kind) {
            behind = behind.or(state.holder);
            state = self
                .blocking
                .wait_timeout(state, CANCEL_POLL)
                .unwrap_or_else(|poisoned| poisoned.into_inner())
                .0;
        }
        waiting.admitted(&mut state);
        state.holder = Some(kind);
        drop(state);
        drop(waiting);
        log_admitted(kind, started.elapsed(), behind);
        EngineTurn { lock: self }
    }
}

fn log_admitted(kind: EngineUse, waited: Duration, behind: Option<EngineUse>) {
    log::info!(
        "engine_priority: admitted kind={} waited_ms={} behind={} window_s={}",
        kind.label(),
        waited.as_millis(),
        behind.map_or("none", EngineUse::label),
        crate::transcription::upload_windows::window_secs(),
    );
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Arc;

    #[tokio::test]
    async fn a_waiting_dictation_goes_before_a_waiting_upload_window() {
        let lock: &'static EnginePriority = Box::leak(Box::new(EnginePriority::new()));
        let first = lock
            .acquire(EngineUse::UploadWindow, || false)
            .await
            .unwrap();
        let order = Arc::new(Mutex::new(Vec::new()));

        let upload_order = order.clone();
        let upload = tokio::spawn(async move {
            let _turn = lock
                .acquire(EngineUse::UploadWindow, || false)
                .await
                .unwrap();
            upload_order.lock().unwrap().push(EngineUse::UploadWindow);
        });
        tokio::time::sleep(Duration::from_millis(20)).await;
        let dictation_order = order.clone();
        let dictation = tokio::spawn(async move {
            let _turn = lock.acquire(EngineUse::Dictation, || false).await.unwrap();
            dictation_order.lock().unwrap().push(EngineUse::Dictation);
            tokio::time::sleep(Duration::from_millis(20)).await;
        });
        tokio::time::sleep(Duration::from_millis(20)).await;
        assert!(lock.dictation_pending());

        drop(first);
        dictation.await.unwrap();
        upload.await.unwrap();
        assert_eq!(
            *order.lock().unwrap(),
            vec![EngineUse::Dictation, EngineUse::UploadWindow]
        );
        assert!(!lock.dictation_pending());
    }

    #[tokio::test]
    async fn a_cancelled_dictation_stops_holding_back_the_upload() {
        let lock: &'static EnginePriority = Box::leak(Box::new(EnginePriority::new()));
        let first = lock.acquire(EngineUse::Dictation, || false).await.unwrap();
        let cancel = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let waiting_cancel = cancel.clone();
        let dictation = tokio::spawn(async move {
            lock.acquire(EngineUse::Dictation, move || {
                waiting_cancel.load(std::sync::atomic::Ordering::SeqCst)
            })
            .await
            .is_none()
        });
        tokio::time::sleep(Duration::from_millis(20)).await;
        cancel.store(true, std::sync::atomic::Ordering::SeqCst);
        assert!(dictation.await.unwrap(), "a cancelled wait gives up");
        drop(first);
        let upload = tokio::time::timeout(
            Duration::from_secs(1),
            lock.acquire(EngineUse::UploadWindow, || false),
        )
        .await
        .expect("the upload is no longer held back");
        assert!(upload.is_some());
    }

    #[test]
    fn a_blocking_caller_waits_for_the_engine_and_releases_it() {
        let lock: &'static EnginePriority = Box::leak(Box::new(EnginePriority::new()));
        let first = lock.acquire_blocking(EngineUse::UploadWindow);
        let waiter = std::thread::spawn(move || {
            let _turn = lock.acquire_blocking(EngineUse::Dictation);
        });
        std::thread::sleep(Duration::from_millis(30));
        assert!(!waiter.is_finished(), "the engine is still held");
        drop(first);
        waiter.join().unwrap();
        let _again = lock.acquire_blocking(EngineUse::UploadWindow);
    }

    #[tokio::test]
    async fn a_worker_that_outlives_its_caller_keeps_the_engine() {
        let turn = ENGINE
            .acquire(EngineUse::UploadWindow, || false)
            .await
            .unwrap();
        let finish = Arc::new(std::sync::Barrier::new(2));
        let worker_finish = finish.clone();
        let caller = holding(turn, async move {
            let held = held();
            let _ = tokio::task::spawn_blocking(move || {
                let _held = held;
                worker_finish.wait();
            })
            .await;
        });
        assert!(
            tokio::time::timeout(Duration::from_millis(50), caller)
                .await
                .is_err(),
            "the caller's hard timeout fires"
        );
        let admitted = tokio::time::timeout(
            Duration::from_millis(100),
            ENGINE.acquire(EngineUse::Dictation, || false),
        )
        .await;
        assert!(
            admitted.is_err(),
            "the engine stays held while the worker runs"
        );
        let release = tokio::task::spawn_blocking(move || finish.wait());
        let admitted = tokio::time::timeout(
            Duration::from_secs(1),
            ENGINE.acquire(EngineUse::Dictation, || false),
        )
        .await
        .expect("the engine is free once the worker exits");
        assert!(admitted.is_some());
        release.await.unwrap();
    }
}
