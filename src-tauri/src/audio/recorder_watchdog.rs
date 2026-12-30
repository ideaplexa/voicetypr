use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::thread;
use std::time::Duration;

use tauri::{AppHandle, EventId, Listener, Manager};

use crate::commands::audio::{current_take, stop_recording_with_mode, RecorderState};
use crate::{get_recording_state, RecordingState};

const ACTIVE_POLL_INTERVAL: Duration = Duration::from_millis(250);

struct WakeState {
    stop: bool,
    state_changed: bool,
}

/// Condition-variable wake controller for `RecorderWatchdog`.
/// Parks with 0 Hz wakeups when idle, wakes immediately on recording state
/// changes or `Drop`, and polls at `ACTIVE_POLL_INTERVAL` only while recording.
struct WatchdogWake {
    state: Mutex<WakeState>,
    condvar: Condvar,
}

impl WatchdogWake {
    fn new() -> Self {
        Self {
            state: Mutex::new(WakeState {
                stop: false,
                state_changed: false,
            }),
            condvar: Condvar::new(),
        }
    }

    /// Clear any pending state-change signal before reading recording state.
    /// Returns `false` if stop has been requested.
    fn begin_iteration(&self) -> bool {
        let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
        if state.stop {
            return false;
        }
        state.state_changed = false;
        true
    }

    fn notify_state_changed(&self) {
        let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
        state.state_changed = true;
        self.condvar.notify_all();
    }

    fn notify_stop(&self) {
        let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
        state.stop = true;
        self.condvar.notify_all();
    }

    /// Wait until the next watchdog check. While `is_recording` is true, wakes
    /// after `poll_interval` (or earlier on stop/state-change). While idle,
    /// parks indefinitely (0 Hz wakeups) until stop or a state change arrives.
    /// Returns `false` if stop has been requested.
    fn wait_next(&self, is_recording: bool, poll_interval: Duration) -> bool {
        let guard = self.state.lock().unwrap_or_else(|e| e.into_inner());
        let guard = if is_recording {
            self.condvar
                .wait_timeout_while(guard, poll_interval, |s| !s.stop && !s.state_changed)
                .unwrap_or_else(|e| e.into_inner())
                .0
        } else {
            self.condvar
                .wait_while(guard, |s| !s.stop && !s.state_changed)
                .unwrap_or_else(|e| e.into_inner())
        };
        !guard.stop
    }
}

/// Background watcher that recovers recorder workers that have exited while
/// app state is still `Recording`.
pub struct RecorderWatchdog {
    wake: Arc<WatchdogWake>,
    started: Arc<AtomicBool>,
    listener_id: Mutex<Option<EventId>>,
    handle: Mutex<Option<thread::JoinHandle<()>>>,
    app: AppHandle,
}

impl RecorderWatchdog {
    pub fn new(app: AppHandle) -> Self {
        Self {
            wake: Arc::new(WatchdogWake::new()),
            started: Arc::new(AtomicBool::new(false)),
            listener_id: Mutex::new(None),
            handle: Mutex::new(None),
            app,
        }
    }

    /// Start the watchdog on a dedicated thread.
    /// Safe to call multiple times - will no-op if already running.
    pub fn start(&self) {
        if self.started.swap(true, Ordering::SeqCst) {
            log::debug!("RecorderWatchdog already running, skipping start");
            return;
        }

        log::info!("Starting RecorderWatchdog");

        let wake_for_event = self.wake.clone();
        let listener_id = self.app.listen("recording-state-changed", move |_| {
            wake_for_event.notify_state_changed();
        });
        if let Ok(mut guard) = self.listener_id.lock() {
            *guard = Some(listener_id);
        }

        let wake = self.wake.clone();
        let app = self.app.clone();

        let handle = thread::spawn(move || {
            let mut auto_stop_dispatched = false;
            let mut dispatched_take = None;

            while wake.begin_iteration() {
                // Read the take before the phase: a stop keyed to an older take yields.
                let take = current_take();
                // The once-per-session latch belongs to the take it stopped.
                if dispatched_take != Some(take) {
                    auto_stop_dispatched = false;
                }
                let state = get_recording_state(&app);

                // Probe the recorder mutex only when a stop could be dispatched,
                // avoiding per-tick lock contention while not recording.
                let worker_finished = if state == RecordingState::Recording && !auto_stop_dispatched
                {
                    app.state::<RecorderState>()
                        .inner()
                        .0
                        .lock()
                        .map(|recorder| recorder.recording_thread_finished())
                        .unwrap_or(false)
                } else {
                    false
                };

                // A take replaced during the probe is judged on the next tick.
                let worker_finished = worker_finished && current_take() == take;
                let (dispatch_stop, next_dispatched) =
                    watchdog_tick(state, worker_finished, auto_stop_dispatched);
                auto_stop_dispatched = next_dispatched;

                if dispatch_stop {
                    dispatched_take = Some(take);
                    log::info!(
                        "RecorderWatchdog: recorder thread finished while state=Recording; driving stop flow"
                    );

                    let app_for_stop = app.clone();
                    tauri::async_runtime::spawn(async move {
                        let recorder_state = app_for_stop.state::<RecorderState>();
                        // System stop: no post-roll, and only for the take observed.
                        if let Err(err) = stop_recording_with_mode(
                            app_for_stop.clone(),
                            recorder_state,
                            Duration::ZERO,
                            Some(take.generation()),
                        )
                        .await
                        {
                            log::error!("RecorderWatchdog auto-stop failed: {}", err);
                        }
                    });
                }

                if !wake.wait_next(state == RecordingState::Recording, ACTIVE_POLL_INTERVAL) {
                    break;
                }
            }
        });

        if let Ok(mut guard) = self.handle.lock() {
            *guard = Some(handle);
        }
    }
}

/// Per-tick decision for the recorder watchdog, extracted as a pure function so
/// the re-arm / once-per-session / state-gate behavior is unit-testable without
/// an `AppHandle`. Returns `(dispatch_stop, next_dispatched)`.
///
/// Leaving `Recording` re-arms the watchdog for the next session; within a
/// `Recording` session we drive `stop` at most once, and only after the worker
/// thread has actually finished.
fn watchdog_tick(state: RecordingState, worker_finished: bool, dispatched: bool) -> (bool, bool) {
    if state != RecordingState::Recording {
        return (false, false);
    }
    if dispatched {
        return (false, true);
    }
    if worker_finished {
        (true, true)
    } else {
        (false, false)
    }
}

impl Drop for RecorderWatchdog {
    fn drop(&mut self) {
        if let Ok(mut guard) = self.listener_id.lock() {
            if let Some(id) = guard.take() {
                self.app.unlisten(id);
            }
        }
        self.wake.notify_stop();

        if let Ok(mut guard) = self.handle.lock() {
            if let Some(handle) = guard.take() {
                if let Err(err) = handle.join() {
                    log::debug!("RecorderWatchdog thread join failed: {:?}", err);
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{watchdog_tick, WatchdogWake};
    use crate::RecordingState;
    use std::sync::Arc;
    use std::time::{Duration, Instant};

    #[test]
    fn never_dispatches_outside_recording_and_clears_latch() {
        for state in [
            RecordingState::Idle,
            RecordingState::Starting,
            RecordingState::Stopping,
            RecordingState::Transcribing,
            RecordingState::Error,
        ] {
            // Even a carried-in finished+dispatched latch is reset, never fires.
            assert_eq!(watchdog_tick(state, true, true), (false, false));
            assert_eq!(watchdog_tick(state, false, false), (false, false));
        }
    }

    #[test]
    fn waits_while_recording_until_worker_finishes() {
        assert_eq!(
            watchdog_tick(RecordingState::Recording, false, false),
            (false, false)
        );
    }

    #[test]
    fn dispatches_once_when_worker_finishes_while_recording() {
        assert_eq!(
            watchdog_tick(RecordingState::Recording, true, false),
            (true, true)
        );
    }

    #[test]
    fn does_not_double_dispatch_within_a_recording_session() {
        assert_eq!(
            watchdog_tick(RecordingState::Recording, true, true),
            (false, true)
        );
    }

    #[test]
    fn re_arms_after_leaving_and_re_entering_recording() {
        // Session 1: worker finishes -> dispatch + latch.
        let (d1, latch) = watchdog_tick(RecordingState::Recording, true, false);
        assert!(d1 && latch);
        // Still recording, already dispatched -> no repeat, latch held.
        let (d2, latch) = watchdog_tick(RecordingState::Recording, true, latch);
        assert!(!d2 && latch);
        // Recording ended -> latch clears.
        let (d3, latch) = watchdog_tick(RecordingState::Idle, false, latch);
        assert!(!d3 && !latch);
        // Session 2: worker finishes -> dispatch again (recovery re-arms).
        let (d4, latch) = watchdog_tick(RecordingState::Recording, true, latch);
        assert!(d4 && latch);
    }

    #[test]
    fn idle_wake_parks_until_state_change_or_immediate_stop() {
        let wake = Arc::new(WatchdogWake::new());
        let wake_thread = Arc::clone(&wake);
        let handle = std::thread::spawn(move || {
            assert!(wake_thread.begin_iteration());
            // Idle wait wakes immediately on state change.
            assert!(wake_thread.wait_next(false, Duration::from_secs(60)));
            assert!(wake_thread.begin_iteration());
            // Active wait wakes immediately on stop rather than sleeping 60 s.
            assert!(!wake_thread.wait_next(true, Duration::from_secs(60)));
        });

        std::thread::sleep(Duration::from_millis(15));
        let started = Instant::now();
        wake.notify_state_changed();
        std::thread::sleep(Duration::from_millis(15));
        wake.notify_stop();
        handle.join().unwrap();
        assert!(
            started.elapsed() < Duration::from_secs(1),
            "watchdog wake/stop stalled for {:?}",
            started.elapsed()
        );
    }
}
