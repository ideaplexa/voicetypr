//! Every stop that publishes `Stopping` ends its take in a defined state.

use std::path::PathBuf;

use tauri::{AppHandle, Manager};

use crate::commands::audio::StopInFlightGuard;
use crate::commands::dictation_telemetry::DictationCompletionGuard;
use crate::commands::recording_runtime::RecordingRuntime;
use crate::outcome::{present, Outcome, Scope, TranscribeFailed};
use crate::recording::island::RecoveryKind;
use crate::recording::storage::CaptureFiles;
use crate::{AppState, RecordingState};

/// Armed once a stop has published `Stopping`, owning that stop's in-flight
/// guard. An exit that settles the take itself calls
/// [`TakeFinalizer::settled`]. Any other exit (a `?`, a panic) recovers the
/// take off the stop's own stack: it keeps the audio it holds as a recovery
/// card, or reports the failure when it holds none, and returns the session to
/// Idle. Recovery keeps the stop guard and the capture lease until it is done,
/// and does nothing once the take is no longer this stop's to settle: replaced
/// by a newer take, cancelled, or already out of `Stopping`.
#[must_use = "an unsettled take is recovered when the finalizer drops"]
pub(crate) struct TakeFinalizer<R: RecordingRuntime> {
    app: AppHandle<R>,
    generation: u64,
    stop: Option<StopInFlightGuard>,
    audio: Option<(PathBuf, Option<CaptureFiles>)>,
    completion: Option<DictationCompletionGuard>,
    settled: bool,
}

impl<R: RecordingRuntime> TakeFinalizer<R> {
    pub(crate) fn arm(app: &AppHandle<R>, generation: u64, stop: StopInFlightGuard) -> Self {
        Self {
            app: app.clone(),
            generation,
            stop: Some(stop),
            audio: None,
            completion: None,
            settled: false,
        }
    }

    /// The take's audio, and the lease keeping its capture on disk, are owned
    /// by this stop from here on.
    pub(crate) fn holds(&mut self, audio: PathBuf, capture: Option<CaptureFiles>) {
        self.audio = Some((audio, capture));
    }

    pub(crate) fn complete_after_recovery(&mut self, completion: DictationCompletionGuard) {
        self.completion = Some(completion.awaiting_recovery());
    }

    /// This exit already left the take in a defined state.
    pub(crate) fn settled(mut self) {
        self.settled = true;
    }
}

impl<R: RecordingRuntime> Drop for TakeFinalizer<R> {
    fn drop(&mut self) {
        if self.settled {
            return;
        }
        log::error!("Stop exited without settling its take; recovering it");
        tauri::async_runtime::spawn(recover(
            self.app.clone(),
            self.generation,
            self.audio.take(),
            self.stop.take(),
            self.completion.take(),
        ));
    }
}

async fn recover<R: RecordingRuntime>(
    app: AppHandle<R>,
    generation: u64,
    audio: Option<(PathBuf, Option<CaptureFiles>)>,
    _stop: Option<StopInFlightGuard>,
    _completion: Option<DictationCompletionGuard>,
) {
    // The take's own question: still wanted, and (while it is the newest take)
    // still the one the mic state says is stopping.
    let owned = {
        let state = app.state::<AppState>();
        !crate::recording::take::abandoned(generation)
            && !state.is_take_cancelled(generation)
            && (crate::commands::audio::recording_generation_is_stale(generation)
                || state.get_current_state() == RecordingState::Stopping)
    };
    if !owned {
        return;
    }
    match (audio, R::native(&app)) {
        (Some((path, _capture)), Some(native)) => {
            crate::recording::kept::handoff(native, generation, &path, RecoveryKind::Integrity)
                .await;
        }
        _ => present(
            &app,
            Scope::take(generation),
            Outcome::TranscribeFailed(TranscribeFailed {
                retry_from_history: false,
            }),
        ),
    }
    app.state::<AppState>()
        .pending_start
        .with_current(generation, || {
            crate::update_recording_state(&app, RecordingState::Idle, None);
        });
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::AtomicU64;
    use std::sync::Arc;

    type App = tauri::App<tauri::test::MockRuntime>;

    struct Take {
        app: App,
        generation: u64,
        stop_in_flight: Arc<AtomicU64>,
        _root: tempfile::TempDir,
    }

    impl Take {
        fn stopping() -> Self {
            let root = tempfile::tempdir().unwrap();
            let mut context = tauri::test::mock_context(tauri::test::noop_assets());
            context.config_mut().identifier = root.path().to_str().unwrap().into();
            let app = tauri::test::mock_builder()
                .plugin(tauri_plugin_store::Builder::default().build())
                .manage(AppState::new())
                .build(context)
                .unwrap();
            let generation = crate::commands::audio::begin_recording_generation();
            let state = app.state::<AppState>();
            for next in [
                RecordingState::Starting,
                RecordingState::Recording,
                RecordingState::Stopping,
            ] {
                state.transition_recording_state(next).unwrap();
            }
            let stop_in_flight = state.stop_in_flight.clone();
            Self {
                app,
                generation,
                stop_in_flight,
                _root: root,
            }
        }

        fn finalizer(&self) -> TakeFinalizer<tauri::test::MockRuntime> {
            let stop = StopInFlightGuard::try_acquire(self.stop_in_flight.clone(), self.generation)
                .unwrap();
            TakeFinalizer::arm(self.app.handle(), self.generation, stop)
        }

        fn state(&self) -> RecordingState {
            self.app.state::<AppState>().get_current_state()
        }

        fn settles(&self) {
            let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
            while StopInFlightGuard::is_held(&self.stop_in_flight) {
                assert!(std::time::Instant::now() < deadline, "recovery never ran");
                std::thread::sleep(std::time::Duration::from_millis(5));
            }
        }
    }

    fn take_notices() -> Vec<serde_json::Value> {
        crate::commands::pill_feedback::with_queue_for_test(|queued| {
            let mut notices = Vec::new();
            queued.retain(|(event, payload)| {
                let notice = *event == "island-notice";
                if notice {
                    notices.push(payload.clone());
                }
                !notice
            });
            notices
        })
    }

    fn lifecycle() -> std::sync::MutexGuard<'static, ()> {
        crate::tests::RECORDING_LIFECYCLE_TEST_LOCK
            .lock()
            .unwrap_or_else(|e| e.into_inner())
    }

    #[test]
    fn a_stop_that_exits_unsettled_says_so_and_returns_to_idle() {
        let _lifecycle = lifecycle();
        let take = Take::stopping();
        take_notices();

        drop(take.finalizer());
        take.settles();

        assert_eq!(take.state(), RecordingState::Idle);
        assert_eq!(
            take_notices(),
            vec![serde_json::json!({ "kind": "transcription_failed" })]
        );
    }

    #[test]
    fn a_settled_stop_is_left_alone() {
        let _lifecycle = lifecycle();
        let take = Take::stopping();
        take_notices();

        take.finalizer().settled();

        assert_eq!(take.state(), RecordingState::Stopping);
        assert!(!StopInFlightGuard::is_held(&take.stop_in_flight));
        assert!(take_notices().is_empty());
    }

    #[test]
    fn a_take_already_out_of_stopping_is_left_alone() {
        let _lifecycle = lifecycle();
        let take = Take::stopping();
        take.app
            .state::<AppState>()
            .transition_recording_state(RecordingState::Idle)
            .unwrap();
        take_notices();

        drop(take.finalizer());
        take.settles();

        assert_eq!(take.state(), RecordingState::Idle);
        assert!(take_notices().is_empty());
    }

    #[test]
    fn a_cancelled_take_is_left_to_its_cancel() {
        let _lifecycle = lifecycle();
        let take = Take::stopping();
        take.app.state::<AppState>().request_cancellation();
        take_notices();

        drop(take.finalizer());
        take.settles();

        assert_eq!(take.state(), RecordingState::Stopping);
        assert!(take_notices().is_empty());
    }

    #[test]
    fn a_superseded_take_leaves_the_newer_one_alone() {
        let _lifecycle = lifecycle();
        let take = Take::stopping();
        crate::commands::audio::begin_recording_generation();
        take_notices();

        drop(take.finalizer());
        take.settles();

        assert_eq!(take.state(), RecordingState::Stopping);
        assert!(take_notices().is_empty());
    }
}
