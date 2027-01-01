//! Keep-warm wiring for the macOS sidecar (MOI-1686); policy lives in
//! `parakeet::keep_warm`.
use std::sync::atomic::Ordering;
use std::sync::Arc;
use std::time::Duration;

use tauri::{AppHandle, Manager};

use super::ParakeetManager;
use crate::parakeet::keep_warm::{InTakeTarget, TakeReload, WarmFuture, WarmRun, WarmTarget};
use crate::parakeet::messages::{ParakeetCommand, ParakeetResponse};
use crate::parakeet::sidecar::{SlotRun, StreamActive, StreamWarmer};

/// The sidecar's reply when no model is loaded (`warmup` in main.swift).
const NOT_LOADED: &str = "Parakeet model is not loaded";
/// A recording-start warm queues briefly behind a request finishing; the
/// heartbeat never waits.
#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
const START_WARM_SLOT_WAIT: Duration = Duration::from_secs(2);

struct SidecarWarm<'a> {
    manager: &'a ParakeetManager,
    app: &'a AppHandle,
    slot_wait: Duration,
    active: Option<StreamActive>,
}

impl WarmTarget for SidecarWarm<'_> {
    fn selected(&self) -> bool {
        use tauri_plugin_store::StoreExt;
        self.app
            .store("settings")
            .ok()
            .and_then(|store| store.get("current_model_engine"))
            .is_some_and(|engine| engine.as_str() == Some("parakeet"))
    }

    fn power(&self) -> crate::runtime_pressure::Power {
        crate::runtime_pressure::power()
    }

    fn busy(&self) -> bool {
        self.manager.real_transcription_busy(self.app)
    }

    fn warm(&self) -> WarmFuture<'_> {
        Box::pin(async move {
            match self
                .manager
                .client
                .send_when_free(&ParakeetCommand::Warmup {}, self.slot_wait, || {
                    self.active
                        .as_ref()
                        .map_or_else(|| !self.busy(), |open| open())
                })
                .await
            {
                SlotRun::Busy => WarmRun::Busy,
                SlotRun::Closed => WarmRun::Closed,
                SlotRun::NoChild => WarmRun::NoModel,
                SlotRun::Ran(Ok(ParakeetResponse::Warmed {
                    warmed: true, ms, ..
                })) => WarmRun::Warmed { ms },
                SlotRun::Ran(Ok(ParakeetResponse::Warmed { error, .. }))
                    if error.as_deref() == Some(NOT_LOADED) =>
                {
                    WarmRun::NoModel
                }
                SlotRun::Ran(_) => WarmRun::Failed,
            }
        })
    }
}

impl InTakeTarget for SidecarWarm<'_> {
    fn open(&self) -> bool {
        self.active.as_ref().is_some_and(|open| open())
    }

    fn warm(&self) -> WarmFuture<'_> {
        WarmTarget::warm(self)
    }
}

/// Preview on: the stream owns the sidecar; its decode loop runs the warm
/// between live decodes and drops one still queued when the stop arrives.
struct StreamInTake {
    active: StreamActive,
    warmer: StreamWarmer,
}

impl InTakeTarget for StreamInTake {
    fn open(&self) -> bool {
        self.warmer.open() && (self.active)()
    }

    fn warm(&self) -> WarmFuture<'_> {
        Box::pin(async move {
            match self.warmer.warm().await {
                Some(ms) => WarmRun::Warmed { ms },
                None if self.open() => WarmRun::Failed,
                None => WarmRun::Closed,
            }
        })
    }
}

impl ParakeetManager {
    pub(super) fn warm_permission(app: AppHandle, generation: u64) -> StreamActive {
        Arc::new(move || {
            app.try_state::<crate::AppState>()
                .is_some_and(|state| take_active(&state, generation))
        })
    }

    pub(super) fn model_loaded_for_keep_warm(&self, app: &AppHandle) {
        self.keep_warm.model_loaded();
        if !self.keep_warm.claim_heartbeat() {
            return;
        }
        let app = app.clone();
        tauri::async_runtime::spawn(async move {
            let manager = app.state::<ParakeetManager>();
            let target = SidecarWarm {
                manager: &manager,
                app: &app,
                slot_wait: Duration::ZERO,
                active: None,
            };
            manager.keep_warm.heartbeat(&target).await;
        });
    }

    /// Recording start: pay a program reload while the user speaks. Skipped
    /// when the engine ran recently; a live-preview stream warms itself.
    #[cfg_attr(not(target_os = "macos"), allow(dead_code))]
    pub(crate) async fn warm_for_recording(&self, app: &AppHandle, generation: u64) {
        let mut target = SidecarWarm {
            manager: self,
            app,
            slot_wait: START_WARM_SLOT_WAIT,
            active: Some(Self::warm_permission(app.clone(), generation)),
        };
        self.keep_warm.recording_start(&target).await;
        target.slot_wait = Duration::ZERO;
        if target.open() {
            self.keep_warm.in_take(&target).await;
        }
    }

    /// Preview on: in-take re-warms through the open decode-ahead stream.
    pub(super) fn spawn_stream_rewarm(
        &self,
        app: &AppHandle,
        warmer: StreamWarmer,
        active: StreamActive,
    ) {
        let app = app.clone();
        tauri::async_runtime::spawn(async move {
            let manager = app.state::<ParakeetManager>();
            let target = StreamInTake { active, warmer };
            manager.keep_warm.recording_start(&target).await;
            if target.open() {
                manager.keep_warm.in_take(&target).await;
            }
        });
    }

    pub(super) fn log_take_reload(
        model_name: &str,
        warm_wait_ms: u64,
        inference_ms: u64,
        audio_seconds: f32,
    ) {
        let reload = TakeReload::classify(warm_wait_ms, inference_ms, audio_seconds);
        if let Some(fields) = reload.log_fields(warm_wait_ms, inference_ms) {
            crate::utils::logger::log_performance(
                "PARAKEET_RELOAD",
                warm_wait_ms.max(inference_ms),
                Some(&format!("model={model_name} {fields}")),
            );
        }
    }
}

fn take_active(state: &crate::AppState, generation: u64) -> bool {
    matches!(
        state.get_current_state(),
        crate::RecordingState::Starting | crate::RecordingState::Recording
    ) && state.capture_interrupts.is_active(generation)
        && !state.is_cancellation_requested()
        && state.stop_in_flight.load(Ordering::SeqCst) != generation
        && !state
            .pending_stop_requested
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .is_some_and(|(owner, _)| owner == generation)
        && !state.stop_intended(generation)
}

#[cfg(test)]
#[test]
fn consumed_stop_cannot_readmit_a_warm_before_the_guard_is_acquired() {
    use crate::RecordingState;
    let state = crate::AppState::new();
    state.capture_interrupts.begin(19);
    state
        .transition_recording_state(RecordingState::Starting)
        .unwrap();
    assert!(take_active(&state, 19));
    state.note_stop_intent(19, RecordingState::Starting);
    assert!(crate::commands::audio::queue_stop_during_start(
        RecordingState::Starting,
        &state.pending_stop_requested,
        19,
        std::time::Instant::now(),
        || state.get_current_state(),
    ));
    state
        .transition_recording_state(RecordingState::Recording)
        .unwrap();
    assert!(state
        .pending_stop_requested
        .lock()
        .unwrap()
        .take()
        .is_some());
    assert_ne!(state.stop_in_flight.load(Ordering::SeqCst), 19);
    assert!(!take_active(&state, 19));
    state.capture_interrupts.begin(20);
    assert!(take_active(&state, 20));
}

#[cfg(test)]
#[test]
fn warm_requires_the_original_uncancelled_capture_before_stop() {
    use crate::RecordingState;
    let state = crate::AppState::new();
    state.capture_interrupts.begin(1);
    state
        .transition_recording_state(RecordingState::Starting)
        .unwrap();
    assert!(take_active(&state, 1));
    *state.pending_stop_requested.lock().unwrap() = Some((1, std::time::Instant::now()));
    assert!(!take_active(&state, 1));
    state.pending_stop_requested.lock().unwrap().take();
    state
        .transition_recording_state(RecordingState::Recording)
        .unwrap();
    assert!(take_active(&state, 1));
    state.capture_interrupts.begin(2);
    assert!(!take_active(&state, 1));
    assert!(take_active(&state, 2));
    state.request_cancellation();
    assert!(!take_active(&state, 2));
    state.begin_take_cancellation(2);
    state.stop_in_flight.store(2, Ordering::SeqCst);
    assert!(!take_active(&state, 2));
    state
        .transition_recording_state(RecordingState::Stopping)
        .unwrap();
    assert!(!take_active(&state, 2));
}
