//! Generation-scoped stop handoff for `AudioRecorder`.
//!
//! Detaching the active recording handle dispatches `RecorderCommand::Stop` and
//! captures the teardown deadline synchronously under a short mutex hold, while
//! tracking an `InFlightStop` barrier so concurrent cancellations and new starts
//! coordinate cleanly without holding `RecorderState`'s mutex across waits.
use std::sync::{mpsc, Arc, Condvar, Mutex};
use std::time::{Duration, Instant};

use super::control::{CaptureInterrupt, RecorderCommand};
use super::metrics::CaptureAudioMetrics;
use super::STOP_JOIN_TIMEOUT;
use crate::audio::worker::Worker;

pub(super) struct RecordingHandle {
    pub(super) generation: u64,
    pub(super) stop_tx: mpsc::Sender<RecorderCommand>,
    pub(super) thread_handle: Worker<Result<String, String>>,
    pub(super) capture_metrics: Arc<Mutex<Option<CaptureAudioMetrics>>>,
    pub(super) interrupt: Option<CaptureInterrupt>,
}

#[cfg(test)]
impl RecordingHandle {
    pub(super) fn for_test(
        stop_tx: mpsc::Sender<RecorderCommand>,
        thread_handle: Worker<Result<String, String>>,
        capture_metrics: Arc<Mutex<Option<CaptureAudioMetrics>>>,
    ) -> Self {
        Self {
            generation: 0,
            stop_tx,
            thread_handle,
            capture_metrics,
            interrupt: None,
        }
    }
}

/// Shared coordination handle published on `AudioRecorder` while a detached
/// stop is joining the capture worker off-lock.
#[derive(Clone)]
pub struct InFlightStop {
    pub(super) generation: u64,
    stop_tx: mpsc::Sender<RecorderCommand>,
    interrupt: Option<CaptureInterrupt>,
    done: Arc<(Mutex<bool>, Condvar)>,
    done_notify: Arc<tokio::sync::Notify>,
}

impl InFlightStop {
    pub(super) fn new(
        generation: u64,
        stop_tx: mpsc::Sender<RecorderCommand>,
        interrupt: Option<CaptureInterrupt>,
    ) -> Self {
        Self {
            generation,
            stop_tx,
            interrupt,
            done: Arc::new((Mutex::new(false), Condvar::new())),
            done_notify: Arc::new(tokio::sync::Notify::new()),
        }
    }

    /// Cut any in-progress post-roll immediately without acquiring the
    /// recorder mutex.
    pub fn interrupt_now(&self) {
        if let Some(interrupt) = &self.interrupt {
            interrupt.interrupt();
        }
        let _ = self.stop_tx.send(RecorderCommand::Stop {
            post_roll: Duration::ZERO,
        });
    }

    fn is_done(&self) -> bool {
        *self.done.0.lock().unwrap_or_else(|e| e.into_inner())
    }

    fn mark_done(&self) {
        let mut done = self.done.0.lock().unwrap_or_else(|e| e.into_inner());
        *done = true;
        self.done.1.notify_all();
        drop(done);
        self.done_notify.notify_waiters();
    }

    /// Wait asynchronously (off the recorder mutex) until the in-flight stop
    /// finishes tearing down the capture thread and writer.
    pub async fn wait_async(&self) {
        let deadline = tokio::time::Instant::now() + STOP_JOIN_TIMEOUT + Duration::from_secs(1);
        loop {
            let notified = self.done_notify.notified();
            tokio::pin!(notified);
            notified.as_mut().enable();
            if self.is_done() {
                return;
            }
            if tokio::time::timeout_at(deadline, notified).await.is_err() {
                return;
            }
        }
    }

    /// Wait synchronously (off the recorder mutex) until the in-flight stop
    /// finishes tearing down the capture thread and writer.
    pub fn wait_blocking(&self) {
        let deadline = Instant::now() + STOP_JOIN_TIMEOUT + Duration::from_secs(1);
        let mut done = self.done.0.lock().unwrap_or_else(|e| e.into_inner());
        while !*done {
            let remaining = deadline.saturating_duration_since(Instant::now());
            if remaining.is_zero() {
                return;
            }
            let (guard, timeout) = self
                .done
                .1
                .wait_timeout(done, remaining)
                .unwrap_or_else(|e| e.into_inner());
            done = guard;
            if timeout.timed_out() {
                return;
            }
        }
    }

    pub(super) fn same_stop(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.done, &other.done)
    }
}

/// Active recording handle detached from `AudioRecorder`.
///
/// `RecorderCommand::Stop` is sent and `deadline` is captured synchronously at
/// construction time; only the worker join + metrics collection runs inside
/// `tokio::task::spawn_blocking`.
pub struct PendingRecordingStop {
    handle: Option<RecordingHandle>,
    deadline: Instant,
    in_flight: InFlightStop,
    in_flight_slot: Arc<Mutex<Option<InFlightStop>>>,
}

impl Drop for PendingRecordingStop {
    fn drop(&mut self) {
        if let Some(handle) = self.handle.take() {
            let _ = handle.stop_tx.send(RecorderCommand::Stop {
                post_roll: Duration::ZERO,
            });
        }
        if let Ok(mut slot) = self.in_flight_slot.lock() {
            if slot
                .as_ref()
                .is_some_and(|active| active.same_stop(&self.in_flight))
            {
                *slot = None;
            }
        }
        self.in_flight.mark_done();
    }
}

impl PendingRecordingStop {
    pub(super) fn begin(
        handle: RecordingHandle,
        post_roll: Duration,
        in_flight_slot: Arc<Mutex<Option<InFlightStop>>>,
    ) -> Self {
        // Dispatch stop and start the outer teardown budget immediately so
        // `spawn_blocking` queue latency never delays post-roll or the timeout.
        let _ = handle.stop_tx.send(RecorderCommand::Stop { post_roll });
        let deadline = Instant::now() + STOP_JOIN_TIMEOUT;
        let in_flight = InFlightStop::new(
            handle.generation,
            handle.stop_tx.clone(),
            handle.interrupt.clone(),
        );
        if let Ok(mut slot) = in_flight_slot.lock() {
            *slot = Some(in_flight.clone());
        }
        Self {
            handle: Some(handle),
            deadline,
            in_flight,
            in_flight_slot,
        }
    }

    /// Block until the capture worker finishes or the synchronously captured
    /// `STOP_JOIN_TIMEOUT` deadline expires, returning result and metrics.
    pub fn wait_blocking(mut self) -> (Result<String, String>, Option<CaptureAudioMetrics>) {
        let Some(handle) = self.handle.take() else {
            return (Err("Not recording".to_string()), None);
        };
        let result = Self::join_before_deadline(handle.thread_handle, self.deadline);
        let metrics = handle
            .capture_metrics
            .lock()
            .ok()
            .and_then(|mut guard| guard.take());
        (result, metrics)
    }

    pub(super) fn wait_blocking_preserving_metrics(mut self) -> Result<String, String> {
        let Some(handle) = self.handle.take() else {
            return Err("Not recording".to_string());
        };
        super::join_recorder_worker(handle.thread_handle, None)
    }

    fn join_before_deadline(
        thread_handle: Worker<Result<String, String>>,
        deadline: Instant,
    ) -> Result<String, String> {
        super::join_recorder_worker(thread_handle, Some(deadline))
    }

    /// Offload ONLY the blocking worker join + metrics collection onto Tokio's
    /// blocking pool (`RecorderCommand::Stop` was already sent synchronously).
    pub async fn wait(self) -> (Result<String, String>, Option<CaptureAudioMetrics>) {
        match tokio::task::spawn_blocking(move || self.wait_blocking()).await {
            Ok(outcome) => outcome,
            Err(err) => (Err(format!("Recording stop task failed: {err}")), None),
        }
    }

    /// Convenience alias used by the stop command path.
    pub async fn stop_recording_with_post_roll(
        self,
        _post_roll: Duration,
    ) -> (Result<String, String>, Option<CaptureAudioMetrics>) {
        self.wait().await
    }
}

impl super::AudioRecorder {
    pub(crate) fn has_in_flight_stop(&self) -> bool {
        self.in_flight_stop
            .lock()
            .map(|guard| guard.is_some())
            .unwrap_or(false)
    }

    pub(crate) fn in_flight_stop_for(&self, generation: u64) -> Option<InFlightStop> {
        self.in_flight_stop.lock().ok().and_then(|guard| {
            guard
                .as_ref()
                .filter(|s| s.generation == generation || s.generation == 0)
                .cloned()
        })
    }

    /// Detach the active recording handle, dispatch `RecorderCommand::Stop`,
    /// and start the teardown deadline synchronously under a short lock so the
    /// caller can release `RecorderState`'s mutex before awaiting the join.
    pub fn take_pending_stop(
        &mut self,
        post_roll: Duration,
    ) -> Result<Option<PendingRecordingStop>, String> {
        let handle = self
            .recording_handle
            .lock()
            .map_err(|e| format!("Failed to acquire lock: {}", e))?
            .take();

        self.clear_side_receivers();
        Ok(handle.map(|h| PendingRecordingStop::begin(h, post_roll, self.in_flight_stop.clone())))
    }

    /// Detach the active handle only if it belongs to `generation`.
    pub fn take_pending_stop_for(
        &mut self,
        generation: u64,
        post_roll: Duration,
    ) -> Result<Option<PendingRecordingStop>, String> {
        let handle = self
            .recording_handle
            .lock()
            .map_err(|e| format!("Failed to acquire lock: {}", e))?
            .take_if(|h| h.generation == generation || h.generation == 0);

        if handle.is_some() {
            self.clear_side_receivers();
        }
        Ok(handle.map(|h| PendingRecordingStop::begin(h, post_roll, self.in_flight_stop.clone())))
    }

    fn clear_side_receivers(&self) {
        if let Ok(mut guard) = self.silence_event_receiver.lock() {
            guard.take();
        }
        if let Ok(mut guard) = self.audio_level_receiver.lock() {
            guard.take();
        }
    }

    pub fn stop_recording(&mut self) -> Result<String, String> {
        self.stop_recording_with_post_roll(Duration::ZERO)
    }

    pub fn stop_recording_with_post_roll(&mut self, post_roll: Duration) -> Result<String, String> {
        let Some(pending) = self.take_pending_stop(post_roll)? else {
            return Err("Not recording".to_string());
        };
        pending.wait_blocking_preserving_metrics()
    }
}
