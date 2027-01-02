//! Transcription task execution for a stopped take, preserving cancellation,
//! persistence, writing, delivery, and failure ordering.
use super::super::*;
use super::{delivery, transcription_failure};
use crate::recording::queue::Ticket;
use crate::recording::storage::CaptureFiles;

pub(super) struct TranscriptionTaskInput {
    pub ticket: Option<Ticket>,
    pub context_finish: crate::context_capture::Finish,
    pub capture_files: Option<CaptureFiles>,
    pub dictation_telemetry: DictationCompletionGuard,
    pub speech_evidence_attempt: SpeechEvidenceAttempt,
    pub low_speech_probability: bool,
    pub app_for_task: AppHandle,
    pub task_generation: u64,
    pub audio_path: PathBuf,
    pub engine_selection: ActiveEngineSelection,
    pub transcription_job: TranscriptionJob,
    pub whisper_pcm: Option<voicetypr_speech::SealedCapture>,
    pub stop_requested: Instant,
    pub recording_config: RecordingConfig,
    pub command_take: bool,
    pub selected_model_name: String,
}

fn emit_enhancing_started<R: tauri::Runtime>(app: &AppHandle<R>, generation: u64) {
    let _ = app.emit(
        "enhancing-started",
        serde_json::json!({ "generation": generation }),
    );
}

pub(super) async fn run_transcription_task(input: TranscriptionTaskInput) {
    let TranscriptionTaskInput {
        ticket: _ticket,
        context_finish: _context_finish,
        capture_files: _capture_files,
        mut dictation_telemetry,
        speech_evidence_attempt: speech_evidence_attempt_for_task,
        low_speech_probability,
        app_for_task,
        task_generation,
        audio_path: audio_path_clone,
        engine_selection: engine_selection_for_task,
        transcription_job,
        whisper_pcm,
        stop_requested,
        recording_config,
        command_take,
        selected_model_name: selected_model_name_for_task,
    } = input;
    dictation_telemetry.facts.outcome = crate::product_analytics::DictationOutcome::Cancelled;
    let mut speech_evidence_attempt = speech_evidence_attempt_for_task;
    log::debug!("Transcription task started");

    // Update state to transcribing
    update_recording_state_for(
        &app_for_task,
        Some(TakeId::new(task_generation)),
        RecordingState::Transcribing,
        None,
    );
    // Also emit legacy event to pill window
    if !recording_generation_is_stale(task_generation)
        && !crate::recording::headless::is(task_generation)
    {
        let _ = emit_to_window(
            &app_for_task,
            "pill",
            "transcription-started",
            serde_json::json!({ "generation": task_generation }),
        );
    }
    // Give UI a moment to render the loader before heavy CPU work
    tokio::task::yield_now().await;
    // Older takes transcribe first; a take cancelled while it waits never starts.
    let queued = Instant::now();
    if !crate::recording::queue::wait_to_transcribe(&app_for_task, task_generation).await {
        finalize_in_flight_audio(task_generation, &audio_path_clone);
        return;
    }
    crate::recording::headless::since(task_generation, "queue_ms", queued);

    // Check for cancellation before loading model
    let app_state = app_for_task.state::<AppState>();
    if app_state.is_take_cancelled(task_generation) {
        speech_evidence_attempt.set_outcome(SpeechEvidenceOutcome::CancelledBeforeEngine);
        log::info!("Transcription cancelled before model loading");
        // The task observed cancellation itself (cancel set the flag but
        // either did not, or could not, abort this handle in time). Remove
        // the task-owned temp recording and release the tracker so the
        // cancelled dictation's audio is never left on disk. This is the
        // SAME cleanup the normal completion path runs below; the old
        // early-cancel branch returned here without it, orphaning the file.
        finalize_in_flight_audio(task_generation, &audio_path_clone);

        // Hide pill window since we're cancelling (only if show_pill_indicator is false)
        if crate::recording::queue::owns_pill(task_generation)
            && should_hide_pill(&app_for_task).await
        {
            if let Err(e) = crate::commands::window::hide_pill_widget(app_for_task.clone()).await {
                log::error!("Failed to hide pill window on cancellation: {}", e);
            }
        }

        update_recording_state_for(
            &app_for_task,
            Some(TakeId::new(task_generation)),
            RecordingState::Idle,
            None,
        );
        return;
    }

    let decode_journey =
        DecodeJourneyGuard::new(engine_selection_for_task.analytics_kind(), task_generation);
    let decode_started = Instant::now();
    crate::recording::headless::injected_stall(task_generation).await;

    let recognition = stop::recognize(
        &app_for_task,
        &engine_selection_for_task,
        &transcription_job,
        &audio_path_clone,
        whisper_pcm,
        task_generation,
        stop_requested,
        &recording_config,
        &mut dictation_telemetry,
    );
    let transcription_result = crate::audio::normalizer::TAKE_LOW_SPEECH
        .scope(low_speech_probability, recognition)
        .await;
    let transcription_result = if crate::recording::headless::faults(task_generation).engine_fail {
        Err(TranscriptionFailure::local(
            "Simulated engine failure".into(),
        ))
    } else {
        transcription_result
    };
    stop::finish_decode(
        decode_journey,
        &engine_selection_for_task,
        &transcription_result,
        decode_started,
        task_generation,
        &mut dictation_telemetry,
    );
    dictation_telemetry.stage_since(
        crate::commands::dictation_telemetry::Stage::Engine,
        decode_started,
    );
    crate::audio::tail_shadow::decoded(task_generation, decode_started);
    crate::recording::headless::since(task_generation, "inference_ms", decode_started);

    speech_evidence_attempt.set_outcome(match &transcription_result {
        Ok(_) => SpeechEvidenceOutcome::EngineSuccess,
        Err(failure) if failure.is_cancelled() => SpeechEvidenceOutcome::CancelledDuringEngine,
        Err(_) => SpeechEvidenceOutcome::EngineFailure,
    });
    let Some(voice_utterance) =
        crate::command_mode::dictation_only(command_take, || match &transcription_result {
            Ok(transcription) => {
                crate::commands::voice_commands::classify(&app_for_task, transcription)
            }
            Err(_) => crate::writing::Utterance::Dictation,
        })
    else {
        finalize_in_flight_audio(task_generation, &audio_path_clone);
        let instruction = transcription_result
            .as_ref()
            .ok()
            .map(|r| r.raw_text.as_str());
        dictation_telemetry.command_result =
            Some(crate::command_mode::finish(&app_for_task, task_generation, instruction).await);
        return;
    };
    // A take with no text to land still tells the user in start order.
    let has_words =
        matches!(&transcription_result, Ok(result) if !is_non_speech_transcript(&result.raw_text));
    if !has_words
        && !crate::recording::queue::wait_to_land(
            &app_for_task,
            task_generation,
            crate::recording::queue::Landing::Outcome,
        )
        .await
    {
        finalize_in_flight_audio(task_generation, &audio_path_clone);
        return;
    }

    // Decide persistence BEFORE touching the file. PRIVACY: a cancelled
    // dictation — or one whose recording generation has gone stale (a newer
    // recording started beneath this task) — is never written to disk, even
    // when the transcription succeeded or failed with a normally-saveable
    // (retryable) failure. This is the PRE-copy snapshot: it reads the
    // flags before the (synchronous) copy so a cancel already in effect
    // skips the write.
    let pre_discard = app_state.is_take_cancelled(task_generation)
        || crate::recording::take::abandoned(task_generation);
    // A voice command is decided here, before any audio is saved, so a
    // command's recording is never written.
    let is_voice_command = matches!(voice_utterance, crate::writing::Utterance::Command(_));
    let mut recording_file = if should_save_recording_audio(
        pre_discard || is_voice_command,
        transcription_result.as_ref().err(),
    ) {
        maybe_save_recording_if_current(&app_for_task, task_generation, &audio_path_clone).await
    } else {
        None
    };
    // POST-COPY RECHECK (Race 2): a cancel/newer-generation arriving
    // DURING the copy slipped past the `pre_discard` snapshot. The delivery
    // gate below catches it and discards the text, but the audio was
    // already persisted — revoke it now so a cancelled dictation is never
    // left on disk, and drop the filename so history does not reference a
    // file we just deleted.
    if delivery_aborted(
        app_state.is_take_cancelled(task_generation),
        task_generation,
    ) && !pre_discard
    {
        if let Some(ref saved) = recording_file {
            revoke_saved_recording(&app_for_task, saved).await;
        }
        recording_file = None;
    }
    // Owned by this task from the copy on (nothing above yields between the
    // copy and here): an abort anywhere below, the kept-audio handoff
    // included, deletes it unless History recorded it.
    #[allow(unused_mut)]
    let mut saved_copy = UnrecordedCopy::new(&app_for_task, recording_file.clone());

    // Clean up the task-owned temp recording and release the in-flight
    // tracker slot regardless of outcome (so a concurrent cancel cannot
    // resurrect a removed path). Shared with the early-cancel branch.
    let recovery = match &transcription_result {
        Ok(result) if is_non_speech_transcript(&result.raw_text) => {
            Some(RecoveryKind::NoSpeech.into())
        }
        Err(failure) => capture_recovery_for_failure(failure, &engine_selection_for_task),
        _ => None,
    };
    if let Some(recovery) = recovery.filter(|_| {
        !delivery_aborted(
            app_state.is_take_cancelled(task_generation),
            task_generation,
        )
    }) {
        match (recovery.kind, &engine_selection_for_task) {
            (
                RecoveryKind::EngineTimedOut | RecoveryKind::EngineFailed,
                ActiveEngineSelection::Whisper { .. } | ActiveEngineSelection::Parakeet { .. },
            ) => {
                crate::recording::kept::handoff_failed_engine(
                    &app_for_task,
                    task_generation,
                    &audio_path_clone,
                    recovery.kind,
                    engine_selection_for_task.engine_name(),
                    engine_selection_for_task.model_name(),
                )
                .await
            }
            _ => {
                crate::recording::kept::handoff(
                    &app_for_task,
                    task_generation,
                    &audio_path_clone,
                    recovery,
                )
                .await
            }
        }
    } else {
        finalize_in_flight_audio(task_generation, &audio_path_clone);
    }

    if delivery_aborted(
        app_state.is_take_cancelled(task_generation),
        task_generation,
    ) {
        // A discard during the kept-audio handoff also revokes the saved copy.
        if let Some(ref saved) = recording_file {
            revoke_saved_recording(&app_for_task, saved).await;
        }
        if !recording_generation_is_stale(task_generation) {
            update_recording_state_for(
                &app_for_task,
                Some(TakeId::new(task_generation)),
                RecordingState::Idle,
                None,
            );
        }
        return;
    }

    match transcription_result {
        Ok(transcription) => {
            // Final gate before delivering a result: reject if the user
            // cancelled, OR if a newer recording started beneath this task
            // (its generation advanced). The generation check is load-
            // bearing: `start_recording` clears the cancellation flag for
            // its own attempt, so the flag alone would let a stale prior-
            // generation result slip through and paste during a newer
            // recording.
            let cancelled = app_state.is_take_cancelled(task_generation);
            let stale = crate::recording::take::abandoned(task_generation);
            if cancelled || stale {
                log::info!(
                    "Transcription result discarded (cancelled={}, stale_generation={})",
                    cancelled,
                    stale
                );
                // Revoke any audio saved for this result. The post-copy
                // recheck above already handles a cancel that arrived DURING
                // the copy; this closes the residual window where a cancel
                // arrives between that recheck and this gate (the audio was
                // persisted and would otherwise be left on disk).
                if let Some(ref saved) = recording_file {
                    revoke_saved_recording(&app_for_task, saved).await;
                }

                // Hide pill window since we're discarding (only if show_pill_indicator is false)
                if crate::recording::queue::owns_pill(task_generation)
                    && should_hide_pill(&app_for_task).await
                {
                    if let Err(e) =
                        crate::commands::window::hide_pill_widget(app_for_task.clone()).await
                    {
                        log::error!("Failed to hide pill window on discard: {}", e);
                    }
                }

                update_recording_state_for(
                    &app_for_task,
                    Some(TakeId::new(task_generation)),
                    RecordingState::Idle,
                    None,
                );
                return;
            }

            log::debug!(
                "Transcription successful, {} chars",
                transcription.raw_text.len()
            );

            // Check if transcription is empty or just noise
            if is_non_speech_transcript(&transcription.raw_text) {
                update_recording_state_for(
                    &app_for_task,
                    Some(TakeId::new(task_generation)),
                    RecordingState::Idle,
                    None,
                );
                dictation_telemetry.no_text(
                    if transcription.raw_text.trim().is_empty() {
                        crate::product_analytics::DictationOutcome::Empty
                    } else {
                        crate::product_analytics::DictationOutcome::NoSpeech
                    },
                    crate::commands::dictation_telemetry::FailureReason::NoSpeechEngine,
                );
                dictation_telemetry.text_ready("");
                log::info!("Whisper returned empty transcription - no speech detected");

                // Emit graceful feedback to user via island feedback
                crate::outcome::present(
                    &app_for_task,
                    crate::outcome::Scope::take(task_generation),
                    crate::outcome::Outcome::NothingHeard(crate::outcome::NothingHeard::NoSpeech),
                );

                // Wait for feedback to show before hiding pill
                let app_for_hide = app_for_task.clone();
                tokio::spawn(async move {
                    tokio::time::sleep(std::time::Duration::from_millis(2500)).await;
                    if recording_generation_is_stale(task_generation) {
                        return;
                    }

                    // Hide pill window (only if show_pill_indicator is false)
                    if !crate::recording::headless::is(task_generation)
                        && should_hide_pill(&app_for_hide).await
                        && !crate::recording::kept::has_generation(task_generation)
                    {
                        if let Err(e) =
                            crate::commands::window::hide_pill_widget(app_for_hide.clone()).await
                        {
                            log::error!("Failed to hide pill window: {}", e);
                        }
                    }

                    // Transition back to Idle
                    update_recording_state_for(
                        &app_for_hide,
                        Some(TakeId::new(task_generation)),
                        RecordingState::Idle,
                        None,
                    );
                });

                return;
            }

            let transcription = match voice_utterance {
                crate::writing::Utterance::Dictation => transcription,
                crate::writing::Utterance::Literal(raw_text) => {
                    crate::transcription::TranscriptionResult {
                        raw_text,
                        ..transcription
                    }
                }
                crate::writing::Utterance::Command(command) => {
                    // A command's keys run only at this take's turn, into its own window.
                    if !crate::recording::queue::wait_to_land(
                        &app_for_task,
                        task_generation,
                        crate::recording::queue::Landing::Text,
                    )
                    .await
                    {
                        update_recording_state_for(
                            &app_for_task,
                            Some(TakeId::new(task_generation)),
                            RecordingState::Idle,
                            None,
                        );
                        return;
                    }
                    if matches!(
                        crate::recording::queue::destination_verdict(task_generation),
                        crate::recording::queue::Verdict::Hold(_)
                    ) {
                        crate::outcome::present(
                            &app_for_task,
                            crate::outcome::Scope::take(task_generation),
                            crate::outcome::Outcome::Note(Note::CommandSkipped {
                                reason: crate::insertion::voice_keys::SkipReason::FocusChanged,
                            }),
                        );
                        update_recording_state_for(
                            &app_for_task,
                            Some(TakeId::new(task_generation)),
                            RecordingState::Idle,
                            None,
                        );
                        return;
                    }
                    let result = crate::commands::voice_commands::run(
                        &app_for_task,
                        command,
                        task_generation,
                    )
                    .await;
                    dictation_telemetry.command(result.is_ok());
                    dictation_telemetry.text_ready("");
                    let feedback_owns_pill = match result {
                        Err(crate::commands::voice_commands::Failure::NoPermission) => true,
                        // Leave the "didn't delete" note up for its usual time.
                        Err(crate::commands::voice_commands::Failure::Skipped)
                            if crate::commands::pill_feedback::keep_visible_for_terminal(
                                &app_for_task,
                            ) =>
                        {
                            crate::commands::pill_feedback::schedule_terminal_hide(
                                &app_for_task,
                                task_generation,
                                "pasted",
                            );
                            true
                        }
                        _ => false,
                    };
                    if !feedback_owns_pill
                        && crate::recording::queue::owns_pill(task_generation)
                        && should_hide_pill(&app_for_task).await
                    {
                        if let Err(e) =
                            crate::commands::window::hide_pill_widget(app_for_task.clone()).await
                        {
                            log::error!("Failed to hide pill window after voice command: {}", e);
                        }
                    }
                    update_recording_state_for(
                        &app_for_task,
                        Some(TakeId::new(task_generation)),
                        RecordingState::Idle,
                        None,
                    );
                    return;
                }
            };

            let polish_runs = crate::writing::job_pipeline_config(
                &app_for_task,
                Some(TakeId::new(task_generation)),
            )
            .is_ok_and(|config| config.polishes());
            if polish_runs {
                crate::recording::queue::set_phase(
                    &app_for_task,
                    task_generation,
                    crate::recording::queue::Phase::Polishing,
                );
            }
            // The capsule's Polishing belongs to the newest take; an older take's row shows its own.
            let should_emit_enhancing = polish_runs
                && !recording_generation_is_stale(task_generation)
                && !crate::recording::headless::is(task_generation);

            if should_emit_enhancing {
                emit_enhancing_started(&app_for_task, task_generation);
            }

            // Backend handles the complete flow
            let app_for_process = app_for_task.clone();
            let text_for_process = transcription.raw_text.clone();
            let model_for_process = transcription.model.clone();
            let transcription_for_process = transcription.clone();
            let should_emit_enhancing_for_task = should_emit_enhancing;
            let recording_file_for_task = recording_file.clone();

            delivery::process_successful_transcription(delivery::SuccessfulTranscriptionInput {
                saved_copy,
                app_for_process,
                transcription_for_process,
                task_generation,
                text_for_process,
                model_for_process,
                should_emit_enhancing_for_task,
                recording_file_for_task,
                dictation_telemetry,
                stop_requested,
            })
            .await;
        }
        Err(failure) => {
            transcription_failure::handle_transcription_failure(
                transcription_failure::TranscriptionFailureInput {
                    dictation_telemetry,
                    failure,
                    app_for_task,
                    task_generation,
                    recording_file,
                    saved_copy,
                    selected_model_name: selected_model_name_for_task,
                },
            )
            .await;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::emit_enhancing_started;
    use std::sync::{Arc, Mutex};
    use tauri::Listener;

    #[test]
    fn enhancing_started_carries_its_take_generation() {
        let app = tauri::test::mock_app();
        let seen = Arc::new(Mutex::new(Vec::new()));
        let listener_seen = seen.clone();
        app.listen("enhancing-started", move |event| {
            let payload: serde_json::Value = serde_json::from_str(event.payload()).unwrap();
            listener_seen
                .lock()
                .unwrap()
                .push(payload["generation"].as_u64());
        });

        emit_enhancing_started(app.handle(), 42);

        assert_eq!(seen.lock().unwrap().as_slice(), &[Some(42)]);
    }
}
