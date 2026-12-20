//! Ordered user feedback, retryable history, and state recovery for transcription failure.
use super::super::*;

pub(super) struct TranscriptionFailureInput {
    pub dictation_telemetry: DictationCompletionGuard,
    pub failure: TranscriptionFailure,
    pub app_for_task: AppHandle,
    pub task_generation: u64,
    pub recording_file: Option<String>,
    pub saved_copy: UnrecordedCopy,
    pub selected_model_name: String,
}

pub(super) async fn handle_transcription_failure(input: TranscriptionFailureInput) {
    let TranscriptionFailureInput {
        mut dictation_telemetry,
        failure,
        app_for_task,
        task_generation,
        recording_file,
        mut saved_copy,
        selected_model_name: selected_model_name_for_task,
    } = input;
    dictation_telemetry.facts.outcome = if failure.is_cancelled() {
        crate::product_analytics::DictationOutcome::Cancelled
    } else {
        crate::product_analytics::DictationOutcome::Failed
    };
    match &failure {
        failure if failure.is_cancelled() => {
            log::info!("Handling transcription cancellation");
            // For cancellation, hide pill (only if show_pill_indicator is false) and go to Idle
            if !crate::recording::headless::is(task_generation)
                && should_hide_pill(&app_for_task).await
            {
                if let Err(hide_err) =
                    crate::commands::window::hide_pill_widget(app_for_task.clone()).await
                {
                    log::error!("Failed to hide pill window on cancellation: {}", hide_err);
                }
            }
            update_recording_state_for(
                &app_for_task,
                Some(TakeId::new(task_generation)),
                RecordingState::Idle,
                None,
            );
        }
        TranscriptionFailure::Local { message: e, .. } if e.contains("too short") => {
            // Handle "too short" errors with specific user feedback
            log::info!("Recording was too short: {}", e);

            // Clean up the audio file
            // The recovery store owns this clip now.

            // Emit specific feedback via island feedback
            emit_recording_too_short_feedback(&app_for_task, "0.5", task_generation);

            // Hide pill after showing feedback
            let app_for_reset = app_for_task.clone();
            tokio::spawn(async move {
                tokio::time::sleep(std::time::Duration::from_millis(2500)).await;
                if recording_generation_is_stale(task_generation) {
                    return;
                }

                // Only hide if show_pill_indicator is false
                if !crate::recording::headless::is(task_generation)
                    && should_hide_pill(&app_for_reset).await
                    && !crate::recording::kept::has_generation(task_generation)
                {
                    if let Err(e) =
                        crate::commands::window::hide_pill_widget(app_for_reset.clone()).await
                    {
                        log::error!("Failed to hide pill window: {}", e);
                    }
                }

                update_recording_state_for(
                    &app_for_reset,
                    Some(TakeId::new(task_generation)),
                    RecordingState::Idle,
                    None,
                );
            });
        }
        TranscriptionFailure::Remote(remote_error) => {
            // Remote server error - emit specific event for system notification
            log::warn!("Remote server error: {}", remote_error);

            let can_retry_from_history = if recording_file.is_some() {
                let app_for_history = app_for_task.clone();
                let model_name = selected_model_name_for_task.clone();
                match save_failed_transcription_if_current(
                    &app_for_history,
                    task_generation,
                    &failure,
                    model_name,
                    &mut saved_copy,
                )
                .await
                {
                    Some(Ok(())) => true,
                    Some(Err(save_err)) => {
                        log::error!("Failed to save failed transcription: {}", save_err);
                        false
                    }
                    None => false,
                }
            } else {
                false
            };

            // Update pill message to guide user to History only when retry is durable
            crate::outcome::present(
                &app_for_task,
                crate::outcome::Scope::take(task_generation),
                crate::outcome::Outcome::TranscribeFailed(crate::outcome::TranscribeFailed {
                    retry_from_history: can_retry_from_history,
                }),
            );

            update_recording_state_for(
                &app_for_task,
                Some(TakeId::new(task_generation)),
                RecordingState::Error,
                Some(failure.message()),
            );

            // Transition back to Idle after showing the error
            let app_for_reset = app_for_task.clone();
            tokio::spawn(async move {
                tokio::time::sleep(std::time::Duration::from_secs(3)).await;
                if recording_generation_is_stale(task_generation) {
                    return;
                }
                if !crate::recording::headless::is(task_generation)
                    && should_hide_pill(&app_for_reset).await
                    && !crate::recording::kept::has_generation(task_generation)
                {
                    if let Err(e) =
                        crate::commands::window::hide_pill_widget(app_for_reset.clone()).await
                    {
                        log::error!("Failed to hide pill window: {}", e);
                    }
                }
                update_recording_state_for(
                    &app_for_reset,
                    Some(TakeId::new(task_generation)),
                    RecordingState::Idle,
                    None,
                );
            });
        }
        TranscriptionFailure::Local { message: e, code } => {
            // Genuine local/cloud failure. If the recording was preserved
            // (save_recordings on), write a retryable failed row so the user
            // can re-transcribe from History instead of losing the dictation.
            let can_retry_from_history = if recording_file.is_some() {
                match save_failed_transcription_if_current(
                    &app_for_task,
                    task_generation,
                    &failure,
                    selected_model_name_for_task.clone(),
                    &mut saved_copy,
                )
                .await
                {
                    Some(Ok(())) => true,
                    Some(Err(save_err)) => {
                        log::error!("Failed to save failed transcription: {}", save_err);
                        false
                    }
                    None => false,
                }
            } else {
                false
            };

            update_recording_state_for(
                &app_for_task,
                Some(TakeId::new(task_generation)),
                RecordingState::Error,
                Some(e.clone()),
            );

            // Log the full internal detail before any feedback so nothing is lost.
            log::warn!("Local transcription failure: {}", e);

            // A rejected key's kept card names the key; with nothing kept,
            // the key blocker is the take's one message.
            crate::outcome::present(
                &app_for_task,
                crate::outcome::Scope::take(task_generation),
                if *code == Some(TranscriptionErrorCode::Unauthorized)
                    && !crate::recording::kept::has_generation(task_generation)
                {
                    crate::outcome::Outcome::Refused(crate::outcome::Refusal::CloudKeyRejected)
                } else {
                    crate::outcome::Outcome::TranscribeFailed(crate::outcome::TranscribeFailed {
                        retry_from_history: can_retry_from_history,
                    })
                },
            );

            // Transition back to Idle after a delay so we don't get stuck.
            let app_for_reset = app_for_task.clone();
            tokio::spawn(async move {
                tokio::time::sleep(std::time::Duration::from_secs(2)).await;
                if recording_generation_is_stale(task_generation) {
                    return;
                }
                log::debug!("Resetting from Error to Idle state after transcription failure");
                if !crate::recording::headless::is(task_generation)
                    && should_hide_pill(&app_for_reset).await
                    && !crate::recording::kept::has_generation(task_generation)
                {
                    if let Err(e) =
                        crate::commands::window::hide_pill_widget(app_for_reset.clone()).await
                    {
                        log::error!("Failed to hide pill window: {}", e);
                    }
                }
                update_recording_state_for(
                    &app_for_reset,
                    Some(TakeId::new(task_generation)),
                    RecordingState::Idle,
                    None,
                );
            });
        }
    }
}
