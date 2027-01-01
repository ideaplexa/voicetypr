//! Cancel restores only its captured generation, before any telemetry await.
use super::*;

pub(super) async fn cancel<R: RecordingRuntime>(app: AppHandle<R>) -> Result<(), String> {
    let state = app.state::<AppState>();
    let (cancel_generation, skip_cleanup, _) = state.pending_start.begin_cancel(&state);
    if skip_cleanup {
        return Ok(());
    }
    finish_cancel(app, cancel_generation, None)
        .await
        .map(|_| ())
}

impl TakeId {
    pub(crate) async fn cancel<R: RecordingRuntime>(self, app: AppHandle<R>) -> Result<(), String> {
        let state = app.state::<AppState>();
        let generation = self.generation();
        let latched = state.pending_start.with_current(generation, || {
            if matches!(
                state.get_current_state(),
                RecordingState::Idle | RecordingState::Error
            ) && !crate::recording::queue::owns_alive(&state, generation)
            {
                return false;
            }
            if !crate::recording::queue::latch_cancel(&state, generation) {
                return false;
            }
            state.cancel_capture(generation);
            true
        });
        match latched {
            Some(true) => finish_cancel(app, generation, None).await.map(|_| ()),
            Some(false) => Ok(()),
            None => {
                crate::recording::queue::cancel(&app, generation);
                Ok(())
            }
        }
    }

    /// Cancel only if `self` is still the actively recording take (not
    /// `Stopping`, `Transcribing`, `Idle`, or a newer generation), atomically
    /// coordinating with normal stop ownership via `StopInFlightGuard`.
    pub(crate) async fn cancel_if_current<R: RecordingRuntime>(
        self,
        app: AppHandle<R>,
    ) -> Result<bool, String> {
        discard_silence(app, self.generation()).await
    }
}

pub(crate) async fn cancel_file_take(app: AppHandle, generation: u64) -> bool {
    TakeId::new(generation).cancel(app).await.is_ok()
}

pub(super) async fn discard_silence<R: RecordingRuntime>(
    app: AppHandle<R>,
    generation: u64,
) -> Result<bool, String> {
    let state = app.state::<AppState>();
    let Some(guard) = silence::claim(&state, generation, true) else {
        return Ok(false);
    };
    finish_cancel(app, generation, Some(guard)).await
}

async fn finish_cancel<R: RecordingRuntime>(
    app: AppHandle<R>,
    cancel_generation: u64,
    silence_guard: Option<StopInFlightGuard>,
) -> Result<bool, String> {
    let state = app.state::<AppState>();
    let Some(phase) = state.pending_start.with_current(cancel_generation, || {
        super::super::ai_lifecycle::cancel_take(cancel_generation);
        crate::recording::kept::cancel_generation(&app, cancel_generation);
        crate::recording::queue::abort_task(cancel_generation);
        if let Some(audio) = take_in_flight_transcription_audio() {
            let _ = std::fs::remove_file(audio);
        }
        let phase = state.get_current_state();
        #[cfg(target_os = "windows")]
        if let Some(native) = R::native(&app).filter(|_| phase == RecordingState::Transcribing) {
            native
                .state::<crate::whisper::gpu_sidecar::GpuSidecarClient>()
                .abort_request(&state.cancellation_for(cancel_generation).as_arc());
        }
        phase
    }) else {
        crate::recording::queue::cancel(&app, cancel_generation);
        return Ok(false);
    };
    #[cfg(not(target_os = "windows"))]
    let _ = phase;
    #[cfg(target_os = "windows")]
    if let Some(native) = R::native(&app).filter(|_| phase == RecordingState::Transcribing) {
        native
            .state::<crate::whisper::gpu_sidecar::GpuSidecarClient>()
            .reap_aborted_process_if(|| {
                native
                    .state::<crate::whisper::gpu_sidecar::GpuSidecarClient>()
                    .is_serving(&state.cancellation_for(cancel_generation).as_arc())
            })
            .await;
    }

    enum CancelStopWait {
        Pending(crate::audio::recorder::PendingRecordingStop),
        InFlight(crate::audio::recorder::InFlightStop),
        None,
    }

    let requested = Instant::now();
    // Detach any active handle or capture the generation's in-flight stop
    // under short locks, then wait for teardown OUTSIDE both `pending_start`
    // and `RecorderState` before removing files or publishing `Idle`.
    let Some(stop_action) = state.pending_start.with_current(cancel_generation, || {
        let recorder = app.state::<RecorderState>();
        match recorder.inner().0.lock() {
            Err(error) => Err(format!("Failed to acquire recorder lock: {error}")),
            Ok(mut recorder) => {
                match recorder.take_pending_stop_for(cancel_generation, Duration::ZERO)? {
                    Some(pending) => Ok(CancelStopWait::Pending(pending)),
                    None => Ok(recorder
                        .in_flight_stop_for(cancel_generation)
                        .map_or(CancelStopWait::None, CancelStopWait::InFlight)),
                }
            }
        }
    }) else {
        crate::tinyasr::live::FINALS.discard(cancel_generation);
        return Ok(false);
    };
    let (result, metrics) = match stop_action {
        Err(error) => (Err(error), None),
        Ok(CancelStopWait::Pending(pending)) => {
            let (stop_result, metrics) = pending.wait().await;
            (stop_result.map(|_| ()), Some(metrics))
        }
        Ok(CancelStopWait::InFlight(in_flight)) => {
            in_flight.interrupt_now();
            in_flight.wait_async().await;
            (Ok(()), None)
        }
        Ok(CancelStopWait::None) => (Ok(()), None),
    };
    crate::tinyasr::live::FINALS.discard(cancel_generation);
    let Some((result, metrics)) = state.pending_start.with_current(cancel_generation, || {
        if let Some(path) = state.current_recording_path.take(cancel_generation) {
            if result.is_ok() {
                crate::recording::storage::remove_finished_audio(&path);
            }
        }
        let capture_files = state.capture_files.take(cancel_generation);
        if let Some(files) = &capture_files {
            files.writer_stopped(
                result
                    .as_ref()
                    .err()
                    .is_some_and(|error| crate::recording::storage::writer_may_be_running(error)),
            );
        }
        MEDIA_CONTROLLER.resume_if_we_paused();
        state.esc_pressed_once.store(false, AtomicOrdering::SeqCst);
        if let Ok(mut timeout) = state.esc_timeout_handle.lock() {
            if let Some(task) = timeout.take() {
                task.abort();
            }
        }
        match state.get_current_state() {
            RecordingState::Recording => {
                update_recording_state(&app, RecordingState::Stopping, None)
            }
            RecordingState::Transcribing => log::info!("Transcription cancelled by the user"),
            _ => {}
        }
        update_recording_state(&app, RecordingState::Idle, None);
        // Local files drop here; replacement publication cannot consume them.
        drop(capture_files);
        drop(silence_guard);
        (result, metrics)
    }) else {
        return Ok(false);
    };
    // Both operations derive LIVE state. The hide decision executes on the UI
    // thread, so it cannot hide a replacement's visible island after a hop.
    hide_unneeded_early_pill(&app);
    crate::trigger::engine_host::rebuild_engine_bindings_for_generation(&app, cancel_generation);
    let stopped = metrics.is_some();
    if let (Some(metrics), Some(native)) = (metrics, R::native(&app)) {
        let mut completion =
            DictationCompletionGuard::new(native, requested, metrics, cancel_generation).await;
        completion.facts.outcome = if result.is_ok() {
            crate::product_analytics::DictationOutcome::Cancelled
        } else {
            crate::product_analytics::DictationOutcome::Failed
        };
    }
    // Restoration precedes propagation, including stop timeout/error paths.
    result.map(|_| stopped)
}

#[cfg(test)]
#[path = "audio_cancel_tests.rs"]
mod tests;
