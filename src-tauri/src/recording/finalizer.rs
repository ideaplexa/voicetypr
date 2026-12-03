//! Every stop that publishes `Stopping` ends its take in a defined state.

use std::path::PathBuf;

use tauri::{AppHandle, Manager};

use crate::commands::recording_runtime::RecordingRuntime;
use crate::outcome::{present, Outcome, Scope, TranscribeFailed};
use crate::recording::island::RecoveryKind;
use crate::{AppState, RecordingState};

/// Armed once a stop has published `Stopping`. An exit that settles the take
/// itself calls [`TakeFinalizer::settled`]; any other exit (a `?`, a panic)
/// keeps the audio it holds as a recovery card, or reports the failure when
/// it holds none, and returns the session to Idle.
#[must_use = "an unsettled take is recovered when the finalizer drops"]
pub(crate) struct TakeFinalizer<R: RecordingRuntime> {
    app: AppHandle<R>,
    generation: u64,
    audio: Option<PathBuf>,
    settled: bool,
}

impl<R: RecordingRuntime> TakeFinalizer<R> {
    pub(crate) fn arm(app: &AppHandle<R>, generation: u64) -> Self {
        Self {
            app: app.clone(),
            generation,
            audio: None,
            settled: false,
        }
    }

    /// The take's audio is owned by this stop from here on.
    pub(crate) fn holds(&mut self, audio: PathBuf) {
        self.audio = Some(audio);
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
        log::error!("Stop exited without settling its take; returning to Idle");
        let generation = self.generation;
        let finish = move |app: &AppHandle<R>| {
            app.state::<AppState>()
                .pending_start
                .with_current(generation, || {
                    crate::update_recording_state(app, RecordingState::Idle, None);
                });
        };
        match (self.audio.take(), R::native(&self.app).cloned()) {
            (Some(audio), Some(native)) => {
                let app = self.app.clone();
                tauri::async_runtime::spawn(async move {
                    crate::recording::kept::handoff(
                        &native,
                        generation,
                        &audio,
                        RecoveryKind::Integrity,
                    )
                    .await;
                    finish(&app);
                });
            }
            _ => {
                present(
                    &self.app,
                    Scope::take(generation),
                    Outcome::TranscribeFailed(TranscribeFailed {
                        retry_from_history: false,
                    }),
                );
                finish(&self.app);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::{Arc, Mutex};
    use tauri::Listener;

    type App = tauri::App<tauri::test::MockRuntime>;

    fn stopping_take() -> (App, u64) {
        let app = tauri::test::mock_builder()
            .manage(AppState::new())
            .build(tauri::test::mock_context(tauri::test::noop_assets()))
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
        (app, generation)
    }

    fn notices(app: &App) -> Arc<Mutex<Vec<String>>> {
        let seen = Arc::new(Mutex::new(Vec::new()));
        let sink = seen.clone();
        app.listen_any("island-notice", move |event| {
            sink.lock().unwrap().push(event.payload().to_owned())
        });
        seen
    }

    #[test]
    fn a_stop_that_exits_unsettled_says_so_and_returns_to_idle() {
        let _lifecycle_guard = crate::tests::RECORDING_LIFECYCLE_TEST_LOCK
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        let (app, generation) = stopping_take();
        let seen = notices(&app);

        drop(TakeFinalizer::arm(app.handle(), generation));

        assert_eq!(
            app.state::<AppState>().get_current_state(),
            RecordingState::Idle
        );
        assert_eq!(
            *seen.lock().unwrap(),
            vec![r#"{"kind":"transcription_failed"}"#.to_owned()]
        );
    }

    #[test]
    fn a_settled_stop_is_left_alone() {
        let _lifecycle_guard = crate::tests::RECORDING_LIFECYCLE_TEST_LOCK
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        let (app, generation) = stopping_take();
        let seen = notices(&app);

        TakeFinalizer::arm(app.handle(), generation).settled();

        assert_eq!(
            app.state::<AppState>().get_current_state(),
            RecordingState::Stopping
        );
        assert!(seen.lock().unwrap().is_empty());
    }

    #[test]
    fn a_superseded_take_leaves_the_newer_one_alone() {
        let _lifecycle_guard = crate::tests::RECORDING_LIFECYCLE_TEST_LOCK
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        let (app, stale) = stopping_take();
        crate::commands::audio::begin_recording_generation();
        let seen = notices(&app);

        drop(TakeFinalizer::arm(app.handle(), stale));

        assert_eq!(
            app.state::<AppState>().get_current_state(),
            RecordingState::Stopping
        );
        assert!(seen.lock().unwrap().is_empty());
    }
}
