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
/// it holds none, and returns the session to Idle. A take a newer one has
/// replaced says nothing and leaves the session alone.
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
            _ if crate::commands::audio::recording_generation_is_stale(generation) => {}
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

    type App = tauri::App<tauri::test::MockRuntime>;

    fn stopping_take() -> (App, u64, tempfile::TempDir) {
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
        (app, generation, root)
    }

    fn queued_notices() -> Vec<serde_json::Value> {
        crate::commands::pill_feedback::with_queue_for_test(|queued| {
            std::mem::take(queued)
                .into_iter()
                .filter(|(event, _)| *event == "island-notice")
                .map(|(_, payload)| payload)
                .collect()
        })
    }

    #[test]
    fn a_stop_that_exits_unsettled_says_so_and_returns_to_idle() {
        let _lifecycle_guard = crate::tests::RECORDING_LIFECYCLE_TEST_LOCK
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        let (app, generation, _root) = stopping_take();
        queued_notices();

        drop(TakeFinalizer::arm(app.handle(), generation));

        assert_eq!(
            app.state::<AppState>().get_current_state(),
            RecordingState::Idle
        );
        assert_eq!(
            queued_notices(),
            vec![serde_json::json!({ "kind": "transcription_failed" })]
        );
    }

    #[test]
    fn a_settled_stop_is_left_alone() {
        let _lifecycle_guard = crate::tests::RECORDING_LIFECYCLE_TEST_LOCK
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        let (app, generation, _root) = stopping_take();
        queued_notices();

        TakeFinalizer::arm(app.handle(), generation).settled();

        assert_eq!(
            app.state::<AppState>().get_current_state(),
            RecordingState::Stopping
        );
        assert!(queued_notices().is_empty());
    }

    #[test]
    fn a_superseded_take_leaves_the_newer_one_alone() {
        let _lifecycle_guard = crate::tests::RECORDING_LIFECYCLE_TEST_LOCK
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        let (app, stale, _root) = stopping_take();
        crate::commands::audio::begin_recording_generation();
        queued_notices();

        drop(TakeFinalizer::arm(app.handle(), stale));

        assert_eq!(
            app.state::<AppState>().get_current_state(),
            RecordingState::Stopping
        );
        assert!(queued_notices().is_empty());
    }
}
