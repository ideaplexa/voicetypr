use super::*;

pub(super) fn claim(state: &AppState, generation: u64, discard: bool) -> Option<StopInFlightGuard> {
    state.pending_start.with_current(generation, || {
        if !silence_event_runs_in_state(state.get_current_state())
            || state.is_cancellation_requested()
        {
            return None;
        }
        let guard = StopInFlightGuard::try_acquire(state.stop_in_flight.clone(), generation)?;
        if discard {
            state.cancel_capture(generation);
        }
        Some(guard)
    })?
}

pub(super) async fn handle_timeout(
    app: AppHandle,
    generation: u64,
    action: SilenceTimeoutDisposition,
) {
    let state = app.state::<AppState>();
    let (current, phase) = state.pending_start.current_take(&state);
    if current != generation || !silence_event_runs_in_state(phase) {
        return;
    }
    match action {
        SilenceTimeoutDisposition::StopAndTranscribe => {
            let recorder = app.state::<RecorderState>();
            if let Err(e) = stop_take_with_action(
                app.clone(),
                recorder,
                Duration::ZERO,
                Instant::now(),
                Some(generation),
                phase,
                generation,
                StopAction::Silence,
            )
            .await
            {
                log::error!("Long-silence stop failed: {}", e);
            }
        }
        SilenceTimeoutDisposition::CancelAndDiscard => {
            let result = cancel_cleanup::discard_silence(app.clone(), generation).await;
            let ended = match result {
                Ok(false) => return,
                Ok(true) => crate::outcome::TakeEnded::SilenceDiscarded,
                Err(e) => {
                    log::error!("No-speech timeout cancel failed: {}", e);
                    crate::outcome::TakeEnded::CancelFailed
                }
            };
            notice(&app, generation, ended);
        }
    }
}

pub(super) fn notice(app: &AppHandle, generation: u64, ended: crate::outcome::TakeEnded) {
    if app
        .state::<AppState>()
        .pending_start
        .with_latest_action(generation, || ())
        .is_some()
    {
        crate::outcome::present(
            app,
            crate::outcome::Scope::take(generation),
            crate::outcome::Outcome::TakeEnded(ended),
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::recording::{secure_input::StartPermit, start_source::StartSource};

    #[tokio::test]
    async fn an_expired_silence_discard_leaves_the_next_validation_live() {
        let app = tauri::test::mock_app();
        app.manage(AppState::new());
        let state = app.state::<AppState>();
        let generation = current_recording_generation();
        let request = state
            .pending_start
            .claim(
                &state,
                StartSource::Hotkey,
                StartPermit::capture_state(&state),
            )
            .unwrap();
        assert!(state
            .pending_start
            .with_latest_action(generation, || ())
            .is_none());
        assert!(
            !cancel_cleanup::discard_silence(app.handle().clone(), generation)
                .await
                .unwrap()
        );
        assert!(state.pending_start.cancel());
        drop(request);
    }
}
