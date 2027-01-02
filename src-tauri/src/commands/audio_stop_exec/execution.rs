//! Stop-command orchestration: guard ownership, recorder stop, recovery triage,
//! preparation handoff, transcription spawn, and queue tracking.
use super::super::*;
use super::{preparation, transcription_task};

#[allow(clippy::too_many_arguments)]
pub(in crate::commands::audio) async fn stop_take_with_action(
    app: AppHandle,
    state: State<'_, RecorderState>,
    post_roll: Duration,
    stop_requested: Instant,
    expected_generation: Option<u64>,
    state_before_queue: RecordingState,
    task_generation: u64,
    action: StopAction,
) -> Result<String, String> {
    let send = action == StopAction::Send;
    let stop_start = Instant::now();
    let app_state = app.state::<AppState>();
    let silence_guard = if action == StopAction::Silence {
        let Some(guard) = silence::claim(&app_state, task_generation, false) else {
            return Ok(String::new());
        };
        Some(guard)
    } else {
        None
    };
    if crate::recording::secure_input::system_stop_must_yield(
        expected_generation,
        task_generation,
        state_before_queue,
    ) {
        return Ok(String::new());
    }
    app_state.note_stop_intent(task_generation, state_before_queue);
    crate::context_capture::stop(task_generation);
    if queue_stop_during_start(
        state_before_queue,
        &app_state.pending_stop_requested,
        task_generation,
        stop_requested,
        || app_state.get_current_state(),
    ) {
        log::info!("stop_recording during Starting: queueing pending stop after start");
        if send {
            crate::insertion::send::mark_send_take(task_generation);
        }
        return Ok(String::new());
    }
    let Some(stop_guard) = silence_guard.or_else(|| {
        StopInFlightGuard::try_acquire(app_state.stop_in_flight.clone(), task_generation)
    }) else {
        log::debug!("stop_recording: a stop is already in flight; ignoring duplicate call");
        return Ok(String::new());
    };
    let entry_state = app_state.get_current_state();
    if expected_generation.is_some_and(|expected| expected != task_generation) {
        return Ok(String::new());
    }
    if action == StopAction::Silence
        && (!silence_event_runs_in_state(entry_state)
            || recording_generation_is_stale(task_generation)
            || app_state.is_take_cancelled(task_generation))
    {
        return Ok(String::new());
    }
    if send {
        crate::insertion::send::mark_send_take(task_generation);
    }
    let context_finish = crate::context_capture::Finish(task_generation);

    // Update state to stopping
    log_state_transition("RECORDING", "recording", "stopping", true, None);
    start_cleanup::update_state(&app, task_generation, RecordingState::Stopping, None);
    let mut finalizer = TakeFinalizer::arm(&app, task_generation, stop_guard);
    // The take leaves the mic and joins the queue; its ticket settles it on every exit.
    let ticket = crate::recording::queue::stopped(&app, task_generation);
    // DO NOT request cancellation here - we want transcription to complete!
    // Cancellation should only happen in cancel_recording command

    let mut mic_dropped = false;
    let mut disk_full = false;
    let mut incomplete = false;
    let mut stop_unfinalized = false;
    let mut writer_pending = false;
    let mut stop_integrity_failure = false;
    let mut stop_os_error = None;
    // Stop recording (lock only within this scope to stay Send)
    log::info!("🛑 Stopping recording...");
    #[cfg(all(target_os = "macos", target_arch = "aarch64"))]
    if action != StopAction::Silence && !post_roll.is_zero() {
        crate::whisper::eager_final::release_mark(task_generation);
    }
    let effective_post_roll =
        crate::recording::secure_input::post_roll(&app_state, task_generation, post_roll);
    let stopped;
    let capture_metrics;
    {
        let recorder = {
            let mut guard = state
                .inner()
                .0
                .lock()
                .map_err(|e| format!("Failed to acquire recorder lock: {}", e))?;

            if recording_generation_is_stale(task_generation) {
                finalizer.settled();
                return Ok(String::new());
            }

            // Check if actually recording first and detach the handle under a
            // short lock so the blocking post-roll + drain + finalize wait runs
            // off the recorder mutex and off Tokio worker threads.
            let Some(pending) = guard.take_pending_stop(effective_post_roll)? else {
                log::warn!("stop_recording called but not currently recording");
                // Don't error - just return empty result; only reset if this stop owns the flow.
                drop(guard); // Drop the lock before updating state
                if stop_should_reset_to_idle(entry_state) {
                    start_cleanup::update_state(&app, task_generation, RecordingState::Idle, None);
                } else if entry_state == RecordingState::Stopping
                    && !transcription_task_in_flight(task_generation)
                {
                    // A prior stop left us stuck in Stopping with no in-flight
                    // transcription to advance the state (e.g. it errored before
                    // spawning the transcription task). Recover to Idle so the
                    // hotkey/UI is not frozen until restart. Only safe when no
                    // transcription task is running; otherwise the legit task will
                    // flip Stopping -> Transcribing on its own.
                    log::warn!(
                        "stop_recording: recovering from stuck Stopping state (no transcription in flight)"
                    );
                    start_cleanup::update_state(&app, task_generation, RecordingState::Idle, None);
                } else {
                    log::debug!(
                        "stop_recording: stop/transcribe already in progress (entry state={:?}); not overriding",
                        entry_state
                    );
                }
                finalizer.settled();
                return Ok(String::new());
            };
            pending
        };
        let stop_fut = recorder.stop_recording_with_post_roll(effective_post_roll);
        (stopped, capture_metrics) = stop_fut.await;
    } // MutexGuard dropped here before waiting on spawn_blocking

    let silence_stopped = action == StopAction::Silence && stopped.is_ok();
    let stop_message = match stopped {
        Ok(msg) => msg,
        Err(e) => {
            writer_pending = crate::recording::storage::writer_may_be_running(&e);
            mic_dropped = e.starts_with("Audio device error:");
            disk_full = crate::audio::recorder::stop_error_is_disk_full(&e);
            incomplete = crate::audio::recorder::stop_error_is_incomplete(&e);
            stop_os_error = crate::commands::dictation_telemetry::OsError::in_message(&e);
            log::error!("Recorder stop returned error");
            if crate::audio::recorder::stop_error_is_integrity_failure(&e) {
                stop_integrity_failure = true;
            } else if crate::audio::recorder::stop_error_is_unfinalized(&e) {
                stop_unfinalized = true;
            }
            format!("Recorder stop error: {}", e)
        }
    };
    crate::audio::tail_shadow::released(task_generation, stop_start);
    log::info!("{}", stop_message);
    if let Some(metrics) = capture_metrics {
        if let Some(first_audio_ms) = metrics.start_to_first_audio_ms {
            log::info!("⏱️ [REC TIMING] start_to_first_audio_ms={first_audio_ms}");
        }
        log::info!(
            "Stop post-roll: post_roll_ms={}, post_roll_interrupted={}, post_roll_speech_detected={}",
            metrics.post_roll_ms,
            metrics.post_roll_interrupted,
            metrics.post_roll_speech_detected
        );
    }

    // Monitor system resources after recording stop
    #[cfg(debug_assertions)]
    system_monitor::log_resources_after_operation(
        "RECORDING_STOP",
        stop_start.elapsed().as_millis() as u64,
    );
    crate::recording::headless::capture(task_generation, stop_requested, capture_metrics);

    // Offload media resume (which joins macOS pause polling and spawns osascript)
    // to spawn_blocking so transcription begins immediately. Guarded by the
    // controller's epoch so a newer take's pause is never undone.
    if !crate::recording::headless::is(task_generation) {
        let resume_epoch = app_state.pending_start.with_current(task_generation, || {
            MEDIA_CONTROLLER
                .has_pending_or_active_pause()
                .then(|| MEDIA_CONTROLLER.epoch())
        });
        if let Some(Some(epoch)) = resume_epoch {
            tokio::task::spawn_blocking(move || {
                MEDIA_CONTROLLER.resume_if_we_paused_at(epoch);
            });
        }
    }
    let capture_files = app_state.capture_files.take(task_generation);
    let route = app_state.capture_route.take(task_generation);
    if let Some(files) = &capture_files {
        files.writer_stopped(writer_pending);
        if !writer_pending && crate::recording::headless::is(task_generation) {
            crate::recording::headless::file_audio(task_generation, &files.audio_path());
        }
    }
    let mut dictation_telemetry =
        DictationCompletionGuard::new(&app, stop_requested, capture_metrics, task_generation).await;

    crate::trigger::engine_host::rebuild_engine_bindings_for_generation(&app, task_generation);
    if !stopped_take_is_current(&app_state, task_generation) {
        finalizer.settled();
        return Ok(String::new());
    }

    let command_take = crate::recording::queue::is_command(task_generation);
    let stopped = crate::recording::kept::judge_stopped_capture(
        capture_files
            .as_ref()
            .map(|files| files.audio_path())
            .as_deref(),
        incomplete,
        disk_full,
        stop_unfinalized,
        writer_pending,
        delivery_aborted(
            app_state.is_take_cancelled(task_generation),
            task_generation,
        ),
    );
    if command_take
        && (stop_integrity_failure || stopped.ends_before_delivery() || stopped.keep.is_some())
    {
        discard_cloud_final(task_generation);
        app_state.current_recording_path.take(task_generation);
        crate::command_mode::note(&app, crate::command_mode::Reason::Failed);
        start_cleanup::update_state(&app, task_generation, RecordingState::Idle, None);
        finalizer.settled();
        return Ok(String::new());
    }
    if disk_full {
        let free = app
            .path()
            .app_data_dir()
            .ok()
            .and_then(|dir| crate::recording::storage::free_bytes_for_capture(&dir));
        crate::recording::storage::report_disk_full("mid_take", free, Some(task_generation));
    }
    let ticket =
        match crate::recording::kept::stop_before_delivery(&app, task_generation, ticket, &stopped)
        {
            Ok(ticket) => ticket,
            Err(()) => {
                if !delivery_aborted(
                    app_state.is_take_cancelled(task_generation),
                    task_generation,
                ) {
                    dictation_telemetry.recorder_failed(stop_integrity_failure, stop_os_error);
                }
                start_cleanup::update_state(&app, task_generation, RecordingState::Idle, None);
                finalizer.settled();
                return Ok(String::new());
            }
        };

    // Kept for an explicit retry, never transcribed and delivered here.
    if stop_integrity_failure || stopped.keep.is_some() {
        dictation_telemetry.recorder_failed(stop_integrity_failure, stop_os_error);
        let path = app_state.current_recording_path.take(task_generation);
        if let Some(path) = path {
            if delivery_aborted(
                app_state.is_take_cancelled(task_generation),
                task_generation,
            ) {
                let _ = std::fs::remove_file(path);
            } else {
                let kind = stopped.keep.unwrap_or(RecoveryKind::Integrity);
                keep_in_order(
                    &app,
                    task_generation,
                    ticket,
                    &path,
                    kind,
                    dictation_telemetry,
                )
                .await;
            }
        }
        start_cleanup::update_state(&app, task_generation, RecordingState::Idle, None);
        finalizer.settled();
        return Ok(String::new());
    }

    dictation_telemetry.stop_os_error(stop_os_error);
    // Check if cancellation was requested
    if app_state.is_take_cancelled(task_generation) {
        dictation_telemetry.facts.outcome = crate::product_analytics::DictationOutcome::Cancelled;
        log::info!("Recording was cancelled, skipping transcription");

        // Clean up audio file if it exists
        if let Some(audio_path) = app_state.current_recording_path.take(task_generation) {
            if let Err(e) = std::fs::remove_file(audio_path) {
                log::warn!("Failed to remove cancelled recording: {}", e);
            }
        }

        start_cleanup::update_state(&app, task_generation, RecordingState::Idle, None);
        hide_unneeded_early_pill(&app);

        finalizer.settled();
        return Ok("".to_string());
    }

    if silence_stopped && app_state.get_current_state() == RecordingState::Stopping {
        silence::notice(
            &app,
            task_generation,
            crate::outcome::TakeEnded::SilenceStopped,
        );
    }

    // Get the audio file path
    let audio_path = app_state.current_recording_path.take(task_generation);

    // If no audio path, there was no recording
    let audio_path = match audio_path {
        Some(path) => {
            // Check if file exists and has content
            if let Ok(metadata) = std::fs::metadata(&path) {
                log::debug!("Audio file size: {} bytes", metadata.len());
            } else {
                log::error!("Audio file does not exist");
            }
            path
        }
        None => {
            dictation_telemetry.no_text(
                crate::product_analytics::DictationOutcome::Empty,
                crate::commands::dictation_telemetry::FailureReason::NoAudio,
            );
            log::warn!("No audio file found - no recording was made");
            // Make sure to transition back to Idle state
            start_cleanup::update_state(&app, task_generation, RecordingState::Idle, None);
            finalizer.settled();
            return Ok("".to_string());
        }
    };
    // Register the file the upcoming transcription task will own as EARLY as
    // possible — the moment `stop_recording` takes ownership of the recording
    // path, before model selection / normalization. A `cancel_recording` that
    // arrives in this pre-spawn window (recorder already stopped, task not yet
    // spawned) can otherwise find no task to abort and no tracked path, leaving
    // the cancelled dictation's audio on disk. The slot is re-set just before
    // the spawn below (to the final, possibly-normalized, path), and the task's
    // own early-cancel finalize also removes the file — so a stale slot left by
    // an early-return path that removed the file itself is harmless (a later
    // cancel hits NotFound, the next registration overwrites it).
    set_in_flight_transcription_audio(task_generation, audio_path.clone());

    // Fast-path: handle header-only/empty WAV files before normalization
    if let Ok(meta) = std::fs::metadata(&audio_path) {
        // A valid WAV header is typically 44 bytes; <= 44 implies no audio samples were written
        if meta.len() <= 44 {
            dictation_telemetry.no_text(
                crate::product_analytics::DictationOutcome::Empty,
                crate::commands::dictation_telemetry::FailureReason::NoAudio,
            );

            let kind = if mic_dropped {
                RecoveryKind::MicDroppedEmpty
            } else {
                RecoveryKind::NoSpeech
            };
            keep_in_order(
                &app,
                task_generation,
                ticket,
                &audio_path,
                kind,
                dictation_telemetry,
            )
            .await;
            // Frontend will hide pill after showing feedback
            update_recording_state_for(
                &app,
                Some(TakeId::new(task_generation)),
                RecordingState::Idle,
                None,
            );
            finalizer.settled();
            return Ok("".to_string());
        }
    }
    crate::product_analytics::capture_at(
        crate::product_analytics::ProductEvent::RecordingStopped {
            duration_ms: capture_metrics.as_ref().map(|metrics| metrics.duration_ms),
        },
        task_generation,
    );

    if mic_dropped {
        crate::outcome::present(
            &app,
            crate::outcome::Scope::take(task_generation),
            crate::outcome::Outcome::Note(Note::MicDropped {
                captured_ms: capture_metrics.map(|m| m.duration_ms).unwrap_or(0),
            }),
        );
    }

    // A direct-voice app rule branches before every speech concern: no silence
    // gate, no engine selection, no recognizer, no Polish and no cloud upload.
    if crate::recording::audio_clip::uses_audio_clip(task_generation) {
        finalizer.holds(audio_path.clone(), capture_files.clone());
        if !claim_transcription(&app, task_generation, &audio_path) {
            log::info!("Stop no longer owns its take; skipping audio clip delivery");
            let _ = std::fs::remove_file(&audio_path);
            finalizer.settled();
            return Ok(String::new());
        }
        let app_for_task = app.clone();
        let task_handle = tokio::spawn(crate::recording::audio_clip::finish_stop(
            app_for_task,
            task_generation,
            audio_path,
            ticket,
            capture_files,
            context_finish,
            dictation_telemetry,
        ));
        if let Err(retired) = crate::recording::queue::track_task(task_generation, task_handle) {
            if crate::recording::take::abandoned(task_generation)
                || app.state::<AppState>().is_take_cancelled(task_generation)
            {
                retired.abort();
            }
        }
        finalizer.settled();
        return Ok(String::new());
    }

    let preparation = preparation::prepare_transcription(preparation::PreparationInput {
        app: app.clone(),
        task_generation,
        ticket,
        audio_path,
        capture_metrics,
        mic_dropped,
        route,
        dictation_telemetry,
        finalizer,
    })
    .await;
    let preparation::PreparedTranscription {
        config,
        engine_selection,
        speech_evidence_attempt,
        low_speech_probability,
        audio_path,
        whisper_pcm,
        ticket,
        mut dictation_telemetry,
        mut finalizer,
    } = match preparation {
        preparation::PreparationOutcome::Ready(ready) => *ready,
        preparation::PreparationOutcome::Finished(result) => return result,
    };
    finalizer.holds(audio_path.clone(), capture_files.clone());

    log_with_context(
        log::Level::Debug,
        "Proceeding to transcription",
        &[("stage", "pre_transcription")],
    );
    log::debug!(
        "Using cached config: model={}, speech_language={}, transcription_task={}, final_text_language={}, ai_enabled={}",
        config.current_model,
        config.speech_language,
        config.transcription_task,
        config.final_text_language,
        config.ai_enabled
    );

    let transcription_job =
        match stop::desktop_job(&app, &engine_selection, &config, task_generation) {
            Ok(job) => job,
            Err(error) => {
                dictation_telemetry
                    .fail(crate::commands::dictation_telemetry::FailureReason::ConfigUnavailable);
                finalizer.complete_after_recovery(dictation_telemetry);
                return Err(error);
            }
        };
    let audio_path_clone = audio_path.clone();
    // Use the generation captured when stop_recording took ownership of this
    // audio path, before any model-selection/normalization awaits. Capturing
    // here would let a stale stop adopt a newer recording's generation.
    // A cancelled or replaced take never claims the transcription slots: after
    // Cancel a newer take's stop may run beside this one.
    if !claim_transcription(&app, task_generation, &audio_path_clone) {
        log::info!("Stop no longer owns its take; skipping transcription");
        let _ = std::fs::remove_file(&audio_path_clone);
        finalizer.settled();
        return Ok(String::new());
    }
    let engine_selection_for_task = engine_selection;
    let recording_config = config.clone();
    let selected_model_name_for_task = engine_selection_for_task.failed_history_model().to_string();
    let speech_evidence_attempt_for_task = speech_evidence_attempt;
    // Spawn and track the transcription task
    let app_for_task = app.clone();
    let task_handle = tokio::spawn(crate::whisper::transcriber::ATTEMPT_BACKEND.scope(
        std::cell::Cell::new(None),
        transcription_task::run_transcription_task(transcription_task::TranscriptionTaskInput {
            ticket,
            context_finish,
            capture_files,
            dictation_telemetry,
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
        }),
    ));

    // The task lives on its take's own record, so a cancel reaches only this take.
    if let Err(retired) = crate::recording::queue::track_task(task_generation, task_handle) {
        // A cancelled or replaced take's task never runs on.
        if crate::recording::take::abandoned(task_generation)
            || app.state::<AppState>().is_take_cancelled(task_generation)
        {
            retired.abort();
        }
    }
    finalizer.settled();

    // Return immediately so front-end promise resolves before timeout
    Ok(String::new())
}
