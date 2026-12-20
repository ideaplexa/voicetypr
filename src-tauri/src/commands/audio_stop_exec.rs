//! Linear execution of a stopped take, preserving guard ownership, cancellation checks,
//! recognition, writing, delivery, and history order.
use super::*;

#[allow(clippy::too_many_arguments)]
pub(super) async fn stop_take_with_action(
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

    let capture_metrics;
    let silence_stopped;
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
    {
        let mut recorder = state
            .inner()
            .0
            .lock()
            .map_err(|e| format!("Failed to acquire recorder lock: {}", e))?;

        if recording_generation_is_stale(task_generation) {
            finalizer.settled();
            return Ok(String::new());
        }

        // Check if actually recording first
        if !recorder.is_recording() {
            log::warn!("stop_recording called but not currently recording");
            // Don't error - just return empty result; only reset if this stop owns the flow.
            drop(recorder); // Drop the lock before updating state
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
        }

        let stopped = recorder.stop_recording_with_post_roll(
            crate::recording::secure_input::post_roll(&app_state, task_generation, post_roll),
        );
        silence_stopped = action == StopAction::Silence && stopped.is_ok();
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
        capture_metrics = recorder.take_last_capture_metrics();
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
    } // MutexGuard dropped here BEFORE any await
    crate::recording::headless::capture(task_generation, stop_requested, capture_metrics);

    app_state.pending_start.with_current(task_generation, || {
        MEDIA_CONTROLLER.resume_if_we_paused();
    });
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

    let evidence_class = classify_speech_evidence(capture_metrics, None);
    if evidence_class.would_skip_engine()
        && !(mic_dropped
            && evidence_class
                == crate::audio::speech_evidence::SpeechEvidenceClass::HighConfidenceNoSpeech)
    {
        let mut speech_evidence_attempt =
            SpeechEvidenceAttempt::new("none".to_string(), "pre_engine", capture_metrics)
                .with_shadow_file(&audio_path, task_generation, true);
        if evidence_class
            == crate::audio::speech_evidence::SpeechEvidenceClass::HighConfidenceNoSpeech
        {
            dictation_telemetry.no_text(
                crate::product_analytics::DictationOutcome::NoSpeech,
                crate::commands::dictation_telemetry::FailureReason::NoSpeechGate,
            );
            speech_evidence_attempt.set_outcome(SpeechEvidenceOutcome::SkippedNoSpeech);
            log::info!(
                "Skipping speech engine: capture below calibrated no-speech floor (no sustained speech, negligible energy)"
            );
            let kind = RecoveryKind::NoSpeech;
            keep_in_order(
                &app,
                task_generation,
                ticket,
                &audio_path,
                kind,
                dictation_telemetry,
            )
            .await;
            update_recording_state_for(
                &app,
                Some(TakeId::new(task_generation)),
                RecordingState::Idle,
                None,
            );

            finalizer.settled();
            return Ok(String::new());
        }

        speech_evidence_attempt.set_outcome(SpeechEvidenceOutcome::SkippedNoInput);
        dictation_telemetry.no_text(
            crate::product_analytics::DictationOutcome::Empty,
            crate::commands::dictation_telemetry::FailureReason::SilentInput,
        );
        log::info!("Skipping speech engine: capture contained only exact digital zero samples");
        let kind = if mic_dropped {
            RecoveryKind::MicDroppedEmpty
        } else {
            RecoveryKind::NoSpeech
        };
        keep_silent_in_order(
            &app,
            task_generation,
            ticket,
            &audio_path,
            kind,
            dictation_telemetry,
        )
        .await;
        update_recording_state_for(
            &app,
            Some(TakeId::new(task_generation)),
            RecordingState::Idle,
            None,
        );
        finalizer.settled();
        return Ok(String::new());
    }

    // Decide engine early to optionally skip normalization for cloud providers
    let mut config = match get_recording_config(&app).await {
        Ok(mut config) => {
            crate::recording::headless::apply(task_generation, &mut config);
            config
        }
        Err(_) => {
            dictation_telemetry
                .fail(crate::commands::dictation_telemetry::FailureReason::ConfigUnavailable);
            let kind = RecoveryKind::Integrity;
            keep_in_order(
                &app,
                task_generation,
                ticket,
                &audio_path,
                kind,
                dictation_telemetry,
            )
            .await;
            update_recording_state_for(
                &app,
                Some(TakeId::new(task_generation)),
                RecordingState::Idle,
                None,
            );
            finalizer.settled();
            return Err("Recording configuration unavailable".into());
        }
    };
    if let Some(route) = &route {
        route.restore_direct(&app, &mut config);
    }
    if dictation_telemetry.facts.engine != crate::product_analytics::EngineKind::Remote {
        dictation_telemetry.facts.engine = dictation_engine_from_id(&config.current_engine);
        dictation_telemetry.facts.model = config.current_model.clone();
        if dictation_telemetry.facts.engine == crate::product_analytics::EngineKind::Cloud {
            dictation_telemetry.facts.transport =
                crate::product_analytics::DictationTransport::Rest;
        }
    }

    let remote_settings = app.state::<AsyncMutex<RemoteSettings>>();
    let (active_remote, same_peer_failure) = {
        let settings = remote_settings.lock().await;
        let failure = crate::recording::kept::same_peer_failure(route.as_ref(), &settings);
        (
            route
                .ok_or(())
                .and_then(|route| route.destination(&settings)),
            failure,
        )
    };

    let engine_selection = if !matches!(active_remote, Ok(None)) {
        dictation_telemetry.facts.engine = crate::product_analytics::EngineKind::Remote;
        dictation_telemetry.facts.model.clear();
        dictation_telemetry.facts.transport = crate::product_analytics::DictationTransport::Remote;
        if let Ok(Some(remote_conn)) = active_remote {
            log::info!("🌐 Using remote server for transcription");
            ActiveEngineSelection::Remote {
                server_id: remote_conn.id.clone(),
                server_name: remote_conn.display_name(),
                host: remote_conn.host,
                port: remote_conn.port,
                password: remote_conn.password,
                fingerprint: remote_conn.tls.map(|p| p.fingerprint),
                plaintext_allowed: remote_conn.plaintext_allowed,
            }
        } else {
            dictation_telemetry
                .fail(crate::commands::dictation_telemetry::FailureReason::RemoteOffline);
            finalizer.settled();
            return crate::recording::kept::refuse_unavailable_destination(
                &app,
                &audio_path,
                task_generation,
                ticket,
                same_peer_failure,
                dictation_telemetry,
            )
            .await;
        }
    } else {
        match stop::select_direct_engine(&app, &config, task_generation).await {
            Ok(engine) => engine,
            Err(missing) => {
                dictation_telemetry.fail(missing.reason);
                finalizer.settled();
                return refuse_missing_engine(
                    &app,
                    &audio_path,
                    task_generation,
                    &missing.title,
                    &missing.message,
                    ticket,
                    dictation_telemetry,
                )
                .await;
            }
        }
    };
    let engine_route = engine_selection.route();
    crate::recording::headless::engine(
        task_generation,
        engine_selection.engine_name(),
        engine_selection.model_name(),
    );
    dictation_telemetry.facts.engine = engine_selection.analytics_kind();
    dictation_telemetry.facts.model = match &engine_selection {
        ActiveEngineSelection::Remote { .. } => String::new(),
        _ => engine_selection.model_name().to_string(),
    };
    dictation_telemetry.facts.transport = dictation_transport(&engine_selection, None);
    let mut speech_evidence_attempt = SpeechEvidenceAttempt::new(
        engine_selection.engine_name().to_string(),
        engine_route,
        capture_metrics,
    )
    .with_shadow_file(&audio_path, task_generation, false);
    let (audio_path, whisper_pcm) = match &engine_selection {
        ActiveEngineSelection::Cloud { provider, .. } => {
            log::info!(
                "[RECORD] {} selected — skipping normalization",
                provider.display_name()
            );
            (audio_path, None)
        }
        ActiveEngineSelection::Remote { .. } => {
            log::info!("[RECORD] Remote server selected — skipping normalization");
            (audio_path, None)
        }
        _ => {
            let normalization_started = std::time::Instant::now();
            let whisper = matches!(engine_selection, ActiveEngineSelection::Whisper { .. });
            let prepared = match stop::prepare_local_audio(&audio_path, whisper).await {
                Ok(prepared) => prepared,
                Err(out_path) => {
                    speech_evidence_attempt.set_outcome(SpeechEvidenceOutcome::PreparationFailure);
                    dictation_telemetry.stage_since(
                        crate::commands::dictation_telemetry::Stage::Prepare,
                        normalization_started,
                    );
                    dictation_telemetry
                        .fail(crate::commands::dictation_telemetry::FailureReason::PrepareFailed);
                    log::error!("Audio normalization (decode) failed");
                    if !crate::recording::queue::waits_for_older(task_generation) {
                        update_recording_state_for(
                            &app,
                            Some(TakeId::new(task_generation)),
                            RecordingState::Error,
                            Some("Audio normalization failed".to_string()),
                        );
                    }
                    let kind = RecoveryKind::Integrity;
                    keep_in_order(
                        &app,
                        task_generation,
                        ticket,
                        &audio_path,
                        kind,
                        dictation_telemetry,
                    )
                    .await;
                    let _ = std::fs::remove_file(&out_path);
                    update_recording_state_for(
                        &app,
                        Some(TakeId::new(task_generation)),
                        RecordingState::Idle,
                        None,
                    );
                    finalizer.settled();
                    return Err("Audio normalization failed".to_string());
                }
            };
            let normalized_path = prepared.path;
            log::info!(
                "transcription_stage_timing stage=audio_preparation duration_ms={}",
                normalization_started.elapsed().as_millis()
            );
            speech_evidence_attempt.set_prepared(prepared.metrics);
            dictation_telemetry.stage_since(
                crate::commands::dictation_telemetry::Stage::Prepare,
                normalization_started,
            );
            crate::audio::tail_shadow::prepared(task_generation, normalization_started.elapsed());
            crate::recording::headless::since(task_generation, "prepare_ms", normalization_started);

            crate::recording::storage::remove_after_preparing(task_generation, &audio_path);

            if let Some(label) = stop::too_short(&normalized_path).filter(|_| !mic_dropped) {
                dictation_telemetry.no_text(
                    crate::product_analytics::DictationOutcome::Empty,
                    crate::commands::dictation_telemetry::FailureReason::TooShort,
                );
                speech_evidence_attempt.set_outcome(SpeechEvidenceOutcome::RecordingTooShort);
                let completion = dictation_telemetry.awaiting_recovery();
                settle_in_order(
                    &app,
                    task_generation,
                    ticket,
                    &normalized_path,
                    move |app, path| async move {
                        let _completion = completion;
                        emit_recording_too_short_feedback(&app, label, task_generation);
                        crate::recording::kept::handoff(
                            &app,
                            task_generation,
                            &path,
                            RecoveryKind::NoSpeech,
                        )
                        .await;
                    },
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

            (normalized_path, prepared.pcm)
        }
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
    let router_v2_config = config.clone();
    let selected_model_name_for_task = engine_selection_for_task.failed_history_model().to_string();
    let speech_evidence_attempt_for_task = speech_evidence_attempt;
    // Spawn and track the transcription task
    let app_for_task = app.clone();
    let task_handle = tokio::spawn(
        crate::whisper::transcriber::ATTEMPT_BACKEND.scope(
            std::cell::Cell::new(None),
            async move {
        let _ticket = ticket;
        let _context_finish = context_finish;
        let _capture_files = capture_files;
        dictation_telemetry.facts.outcome = crate::product_analytics::DictationOutcome::Cancelled;
        let mut speech_evidence_attempt = speech_evidence_attempt_for_task;
        log::debug!("Transcription task started");

        // Update state to transcribing
        update_recording_state_for(&app_for_task, Some(TakeId::new(task_generation)), RecordingState::Transcribing, None);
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
            if crate::recording::queue::owns_pill(task_generation) && should_hide_pill(&app_for_task).await {
                if let Err(e) =
                    crate::commands::window::hide_pill_widget(app_for_task.clone()).await
                {
                    log::error!("Failed to hide pill window on cancellation: {}", e);
                }
            }

            update_recording_state_for(&app_for_task, Some(TakeId::new(task_generation)), RecordingState::Idle, None);
            return;
        }

        let decode_journey =
            DecodeJourneyGuard::new(engine_selection_for_task.analytics_kind(), task_generation);
        let decode_started = Instant::now();
        crate::recording::headless::injected_stall(task_generation).await;

        let transcription_result = stop::recognize(
            &app_for_task,
            &engine_selection_for_task,
            &transcription_job,
            &audio_path_clone,
            whisper_pcm,
            task_generation,
            stop_requested,
            &router_v2_config,
            &mut dictation_telemetry,
        ).await;
        let transcription_result = if crate::recording::headless::faults(task_generation).engine_fail {
            Err(TranscriptionFailure::local("Simulated engine failure".into()))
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
        dictation_telemetry.stage_since(crate::commands::dictation_telemetry::Stage::Engine, decode_started);
        crate::audio::tail_shadow::decoded(task_generation, decode_started);
        crate::recording::headless::since(task_generation, "inference_ms", decode_started);

        speech_evidence_attempt.set_outcome(match &transcription_result {
            Ok(_) => SpeechEvidenceOutcome::EngineSuccess,
            Err(failure) if failure.is_cancelled() => SpeechEvidenceOutcome::CancelledDuringEngine,
            Err(_) => SpeechEvidenceOutcome::EngineFailure,
        });
        let Some(voice_utterance) = crate::command_mode::dictation_only(command_take, || {
            match &transcription_result {
                Ok(transcription) => crate::commands::voice_commands::classify(&app_for_task, transcription),
                Err(_) => crate::writing::Utterance::Dictation,
            }
        }) else {
            finalize_in_flight_audio(task_generation, &audio_path_clone);
            let instruction = transcription_result.as_ref().ok().map(|r| r.raw_text.as_str());
            dictation_telemetry.command_result = Some(
                crate::command_mode::finish(&app_for_task, task_generation, instruction).await
            );
            return;
        };
        // A take with no text to land still tells the user in start order.
        let has_words = matches!(&transcription_result, Ok(result) if !is_non_speech_transcript(&result.raw_text));
        if !has_words
            && !crate::recording::queue::wait_to_land(&app_for_task, task_generation, crate::recording::queue::Landing::Outcome).await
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
        let pre_discard =
            app_state.is_take_cancelled(task_generation) || crate::recording::take::abandoned(task_generation);
        // A voice command is decided here, before any audio is saved, so a
        // command's recording is never written.
        let is_voice_command = matches!(voice_utterance, crate::writing::Utterance::Command(_));
        let mut recording_file =
            if should_save_recording_audio(pre_discard || is_voice_command, transcription_result.as_ref().err()) {
                maybe_save_recording_if_current(&app_for_task, task_generation, &audio_path_clone)
                    .await
            } else {
                None
            };
        // POST-COPY RECHECK (Race 2): a cancel/newer-generation arriving
        // DURING the copy slipped past the `pre_discard` snapshot. The delivery
        // gate below catches it and discards the text, but the audio was
        // already persisted — revoke it now so a cancelled dictation is never
        // left on disk, and drop the filename so history does not reference a
        // file we just deleted.
        if delivery_aborted(app_state.is_take_cancelled(task_generation), task_generation) && !pre_discard
        {
            if let Some(ref saved) = recording_file {
                revoke_saved_recording(&app_for_task, saved).await;
            }
            recording_file = None;
        }
        // Owned by this task from the copy on (nothing above yields between the
        // copy and here): an abort anywhere below, the kept-audio handoff
        // included, deletes it unless History recorded it.
        let mut saved_copy = UnrecordedCopy::new(&app_for_task, recording_file.clone());

        // Clean up the task-owned temp recording and release the in-flight
        // tracker slot regardless of outcome (so a concurrent cancel cannot
        // resurrect a removed path). Shared with the early-cancel branch.
        let recovery = match &transcription_result {
            Ok(result) if is_non_speech_transcript(&result.raw_text) => Some(RecoveryKind::NoSpeech.into()),
            Err(failure) => capture_recovery_for_failure(failure, &engine_selection_for_task),
            _ => None,
        };
        if let Some(recovery) = recovery.filter(|_| !delivery_aborted(app_state.is_take_cancelled(task_generation), task_generation)) {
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
                _ => crate::recording::kept::handoff(&app_for_task, task_generation, &audio_path_clone, recovery).await,
            }
        } else {
            finalize_in_flight_audio(task_generation, &audio_path_clone);
        }

        if delivery_aborted(app_state.is_take_cancelled(task_generation), task_generation) {
            // A discard during the kept-audio handoff also revokes the saved copy.
            if let Some(ref saved) = recording_file {
                revoke_saved_recording(&app_for_task, saved).await;
            }
            if !recording_generation_is_stale(task_generation) { update_recording_state_for(&app_for_task, Some(TakeId::new(task_generation)), RecordingState::Idle, None); }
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
                    if crate::recording::queue::owns_pill(task_generation) && should_hide_pill(&app_for_task).await {
                        if let Err(e) =
                            crate::commands::window::hide_pill_widget(app_for_task.clone()).await
                        {
                            log::error!("Failed to hide pill window on discard: {}", e);
                        }
                    }

                    update_recording_state_for(&app_for_task, Some(TakeId::new(task_generation)), RecordingState::Idle, None);
                    return;
                }

                log::debug!(
                    "Transcription successful, {} chars",
                    transcription.raw_text.len()
                );

                // Check if transcription is empty or just noise
                if is_non_speech_transcript(&transcription.raw_text) {
                    update_recording_state_for(&app_for_task, Some(TakeId::new(task_generation)), RecordingState::Idle, None);
                    dictation_telemetry.no_text(
                        if transcription.raw_text.trim().is_empty() { crate::product_analytics::DictationOutcome::Empty } else { crate::product_analytics::DictationOutcome::NoSpeech },
                        crate::commands::dictation_telemetry::FailureReason::NoSpeechEngine,
                    );
                    dictation_telemetry.text_ready("");
                    log::info!("Whisper returned empty transcription - no speech detected");

                    // Emit graceful feedback to user via island feedback
                    crate::outcome::present(&app_for_task, crate::outcome::Scope::take(task_generation), crate::outcome::Outcome::NothingHeard(crate::outcome::NothingHeard::NoSpeech));

                    // Wait for feedback to show before hiding pill
                    let app_for_hide = app_for_task.clone();
                    tokio::spawn(async move {
                        tokio::time::sleep(std::time::Duration::from_millis(2500)).await;
                            if recording_generation_is_stale(task_generation) { return; }

                        // Hide pill window (only if show_pill_indicator is false)
                        if !crate::recording::headless::is(task_generation) && should_hide_pill(&app_for_hide).await && !crate::recording::kept::has_generation(task_generation) {
                            if let Err(e) =
                                crate::commands::window::hide_pill_widget(app_for_hide.clone())
                                    .await
                            {
                                log::error!("Failed to hide pill window: {}", e);
                            }
                        }

                        // Transition back to Idle
                        update_recording_state_for(&app_for_hide, Some(TakeId::new(task_generation)), RecordingState::Idle, None);
                    });

                    return;
                }

                let transcription = match voice_utterance {
                    crate::writing::Utterance::Dictation => transcription,
                    crate::writing::Utterance::Literal(raw_text) => crate::transcription::TranscriptionResult { raw_text, ..transcription },
                    crate::writing::Utterance::Command(command) => {
                        // A command's keys run only at this take's turn, into its own window.
                        if !crate::recording::queue::wait_to_land(&app_for_task, task_generation, crate::recording::queue::Landing::Text).await {
                            update_recording_state_for(&app_for_task, Some(TakeId::new(task_generation)), RecordingState::Idle, None);
                            return;
                        }
                        if matches!(crate::recording::queue::destination_verdict(task_generation), crate::recording::queue::Verdict::Hold(_)) {
                            crate::outcome::present(&app_for_task, crate::outcome::Scope::take(task_generation), crate::outcome::Outcome::Note(Note::CommandSkipped { reason: crate::insertion::voice_keys::SkipReason::FocusChanged }));
                            update_recording_state_for(&app_for_task, Some(TakeId::new(task_generation)), RecordingState::Idle, None);
                            return;
                        }
                        let result = crate::commands::voice_commands::run(&app_for_task, command, task_generation).await;
                        dictation_telemetry.command(result.is_ok());
                        dictation_telemetry.text_ready("");
                        let feedback_owns_pill = match result {
                            Err(crate::commands::voice_commands::Failure::NoPermission) => true,
                            // Leave the "didn't delete" note up for its usual time.
                            Err(crate::commands::voice_commands::Failure::Skipped) if crate::commands::pill_feedback::keep_visible_for_terminal(&app_for_task) => {
                                crate::commands::pill_feedback::schedule_terminal_hide(&app_for_task, task_generation, "pasted");
                                true
                            }
                            _ => false,
                        };
                        if !feedback_owns_pill && crate::recording::queue::owns_pill(task_generation) && should_hide_pill(&app_for_task).await {
                            if let Err(e) = crate::commands::window::hide_pill_widget(app_for_task.clone()).await {
                                log::error!("Failed to hide pill window after voice command: {}", e);
                            }
                        }
                        update_recording_state_for(&app_for_task, Some(TakeId::new(task_generation)), RecordingState::Idle, None);
                        return;
                    }
                };

                let polish_runs = crate::writing::job_pipeline_config(
                    &app_for_task,
                    Some(TakeId::new(task_generation)),
                )
                .is_ok_and(|config| config.polishes());
                if polish_runs {
                    crate::recording::queue::set_phase(&app_for_task, task_generation, crate::recording::queue::Phase::Polishing);
                }
                // The capsule's Polishing belongs to the newest take; an older take's row shows its own.
                let should_emit_enhancing = polish_runs
                    && !recording_generation_is_stale(task_generation)
                    && !crate::recording::headless::is(task_generation);

                if should_emit_enhancing {
                    let _ = app_for_task.emit("enhancing-started", ());
                }

                // Backend handles the complete flow
                let app_for_process = app_for_task.clone();
                let text_for_process = transcription.raw_text.clone();
                let model_for_process = transcription.model.clone();
                let transcription_for_process = transcription.clone();
                let should_emit_enhancing_for_task = should_emit_enhancing;
                let recording_file_for_task = recording_file.clone();

                (async move {
                    let mut saved_copy = saved_copy;
                    let formatting_started = Instant::now();

                    let mut usage_hits = Vec::new();
                    // 1. Process the transcription and enhancement
                    let mut pre_polish_text = None;
                    let (final_text, mut writing_metadata, should_deliver, writing_succeeded) =
                        match crate::commands::ai_lifecycle::recording_polish(
                            task_generation,
                            crate::writing::process_transcription_at(
                                app_for_process.clone(),
                                transcription_for_process.clone(),
                                task_generation,
                                crate::recording::queue::desktop_dictation(task_generation),
                            ),
                        )
                        .await
                        {
                            Ok(writing_result) => {
                                let writing_succeeded = writing_result.ai_error.is_none();
                                if writing_succeeded && polish_was_guarded(&writing_result) {
                                    crate::outcome::present(&app_for_process, crate::outcome::Scope::take(task_generation), crate::outcome::Outcome::Note(Note::PolishSkipped { reason: PolishReason::Guard }));
                                }
                                if let Some(error) = writing_result.ai_error.as_ref() {
                                    crate::outcome::present(&app_for_process, crate::outcome::Scope::take(task_generation), crate::outcome::Outcome::Note(Note::PolishSkipped { reason: island::polish_reason(error) }));
                                    log::warn!(
                                        "AI polish failed with {}; delivering deterministic text",
                                        ai_failure_category(error)
                                    );
                                    if should_emit_enhancing_for_task {
                                        emit_enhancing_failed(&app_for_process, error);
                                    }

                                    if is_ai_auth_error(error)
                                        && !crate::recording::headless::is(task_generation)
                                    {
                                        let _ = emit_to_window(
                                            &app_for_process,
                                            "main",
                                            "ai-enhancement-auth-error",
                                            "Please check your AI API key in settings.",
                                        );
                                    }
                                } else if should_emit_enhancing_for_task {
                                    let _ = app_for_process.emit("enhancing-completed", ());
                                }

                                if writing_result.ai_applied {
                                    log::info!("AI enhancement applied successfully");
                                } else if !writing_result.polish_enabled {
                                    log::debug!("AI enhancement is disabled, using original text");
                                }
                                let polish_outcome = classify_polish_outcome(
                                    writing_result.polish_enabled,
                                    // Long unpunctuated text is kept before any provider call.
                                    writing_result.ai_error.as_ref().is_some_and(|error| {
                                        !matches!(
                                            error,
                                            crate::ai::error::AiProviderError::OutputGuard(
                                                crate::ai::output_guard::OutputGuardReason::LongUnpunctuated
                                            )
                                        )
                                    }),
                                    writing_result.ai_applied,
                                    writing_result.mode,
                                    writing_result.ai_execution.is_some(),
                                );
                                dictation_telemetry.facts.polish = polish_outcome;
                                dictation_telemetry.writing(&writing_result.stage_timings);
                                dictation_telemetry.facts.app_category = writing_result.context_hint.as_ref()
                                    .map(crate::writing::classify)
                                    .unwrap_or(dictation_telemetry.facts.app_category);
                                let (provider_id, model_id) = writing_result
                                    .ai_execution
                                    .as_ref()
                                    .map(|execution| {
                                        (
                                            execution.provider_id.clone(),
                                            execution.model_id.clone(),
                                        )
                                    })
                                    .unwrap_or_default();
                                crate::product_analytics::capture_at(
                                    crate::product_analytics::ProductEvent::PolishFinished {
                                        outcome: polish_outcome,
                                        preset: writing_result.mode.into(),
                                        provider_id,
                                        model_id,
                                    },
                                    task_generation,
                                );
                                let plan = plan_desktop_writing_success(
                                    &transcription_for_process,
                                    &writing_result,
                                );
                                pre_polish_text = writing_result.pre_polish_text;
                                usage_hits = writing_result.usage_hits;
                                debug_assert_eq!(plan.save_history_entries, 1);
                                (
                                    plan.final_text,
                                    plan.writing_metadata,
                                    plan.should_deliver,
                                    writing_succeeded,
                                )
                            }
                            Err(crate::writing::WritingError::TranslationFailed { target_language, .. }) => {
                                crate::outcome::present(&app_for_process, crate::outcome::Scope::take(task_generation), crate::outcome::Outcome::Note(Note::TranslateFailed));
                                if should_emit_enhancing_for_task { let _ = app_for_process.emit("enhancing-failed", ()); }
                                let plan = plan_translation_failure(&transcription_for_process, &target_language);
                                (plan.final_text, plan.writing_metadata, plan.should_deliver, false)
                            }
                            Err(crate::writing::WritingError::OutputLanguageRequiresAi) => {
                                log::warn!("Formatting failed: Final output language requires AI enhancement or native translation");
                                if should_emit_enhancing_for_task {
                                    let _ = app_for_process.emit("enhancing-failed", ());
                                }


                                {
                                    crate::outcome::present(&app_for_process, crate::outcome::Scope::take(task_generation), crate::outcome::Outcome::Note(Note::PolishSkipped { reason: PolishReason::Guard }));
                                    (text_for_process.clone(), None, true, false)
                                }
                            }
                            Err(crate::writing::WritingError::Config(e)) => {
                                log::warn!("Formatting failed: {}", e);
                                if should_emit_enhancing_for_task {
                                    let _ = app_for_process.emit("enhancing-failed", ());
                                }


                                {
                                    crate::outcome::present(&app_for_process, crate::outcome::Scope::take(task_generation), crate::outcome::Outcome::Note(Note::PolishSkipped { reason: PolishReason::Guard }));
                                    (text_for_process.clone(), None, true, false)
                                }
                            }
                        };
                    dictation_telemetry.text_ready(&final_text);
                    crate::recording::headless::since(task_generation, "formatting_ms", formatting_started);
                    // PostHog formatting journey (telemetry funnel removed, plan 047).
                    crate::product_analytics::capture_at(crate::product_analytics::ProductEvent::StageFinished {
                        stage: crate::product_analytics::JourneyStage::Formatting,
                        outcome: if writing_succeeded {
                            crate::product_analytics::JourneyOutcome::Succeeded
                        } else {
                            crate::product_analytics::JourneyOutcome::Failed
                        },
                        duration_ms: formatting_started.elapsed().as_millis() as u64,
                        engine: None,
                    }, task_generation);

                    // 2. Hide pill window first, then insert text with reduced delay
                    let app_state = app_for_process.state::<AppState>();
                    // Recheck (Race 3) after process_transcription: a cancel /
                    // newer-generation arriving during the (long) AI-polish
                    // await is invisible to the outer task's pre-delivery gate,
                    // which already passed. Abort before ANY side effect: no
                    // island feedback, no text insertion, no history; revoke audio.
                    if delivery_aborted(app_state.is_take_cancelled(task_generation), task_generation) {
                        dictation_telemetry.facts.outcome = crate::product_analytics::DictationOutcome::Cancelled;
                        log::info!(
                            "Delivery discarded after enhancement (cancelled/stale gen={})",
                            task_generation
                        );
                        if let Some(ref saved) = recording_file_for_task {
                            revoke_saved_recording(&app_for_process, saved).await;
                        }
                        if crate::recording::queue::owns_pill(task_generation) && should_hide_pill(&app_for_process).await {
                            if let Err(e) =
                                crate::commands::window::hide_pill_widget(app_for_process.clone())
                                    .await
                            {
                                log::error!(
                                    "Failed to hide pill window on discarded delivery: {}",
                                    e
                                );
                            }
                        }
                        update_recording_state_for(&app_for_process, Some(TakeId::new(task_generation)), RecordingState::Idle, None);
                        return;
                    }

                    // Text lands strictly in start order, and never while a newer take is on the mic.
                    if !crate::recording::queue::wait_to_land(&app_for_process, task_generation, crate::recording::queue::Landing::Text).await {
                        dictation_telemetry.facts.outcome = crate::product_analytics::DictationOutcome::Cancelled;
                        if let Some(ref saved) = recording_file_for_task {
                            revoke_saved_recording(&app_for_process, saved).await;
                        }
                        update_recording_state_for(&app_for_process, Some(TakeId::new(task_generation)), RecordingState::Idle, None);
                        return;
                    }
                    dictation_telemetry.landing_permitted();
                    // Now handle text insertion or clipboard copy based on auto_paste_transcription.
                    // Missing setting keys default inside get_settings; actual settings-read failures fail closed
                    // to avoid surprising paste into the wrong app.
                    let auto_paste = match get_settings(app_for_process.clone()).await {
                        Ok(settings) => settings.auto_paste_transcription,
                        Err(error) => {
                            log::error!("Failed to read auto-paste setting: {}", error);
                            false
                        }
                    };
                    // Nothing is pasted into a place this take did not start in.
                    let held = crate::recording::queue::held_reason(task_generation, auto_paste && should_deliver);

                    // Preserve focus-safe insertion ordering unless the native
                    // pill is proven non-activating. Never show it for feedback.
                    let mut pill_hidden = false;
                    if held.is_none()
                        && !crate::recording::headless::is(task_generation)
                        && should_hide_pill(&app_for_process).await
                        && !(should_deliver && crate::commands::pill_feedback::keep_visible_for_terminal(&app_for_process))
                    {
                        if let Some(window_manager) = app_state.get_window_manager() {
                            match window_manager.hide_pill_window().await {
                                Ok(hidden) => pill_hidden = hidden,
                                Err(e) => log::error!("Failed to hide pill window: {}", e),
                            }
                        } else {
                            log::error!("WindowManager not initialized");
                        }
                    }
                    if let Some(settle) = focus_settle_after_hide(pill_hidden) {
                        tokio::time::sleep(settle).await;
                    }

                    if !should_deliver {
                        dictation_telemetry.fail(crate::commands::dictation_telemetry::FailureReason::NotDelivered);
                        update_recording_state_for(&app_for_process, Some(TakeId::new(task_generation)), RecordingState::Idle, None);
                        return;
                    }

                    let mut delivery_journey = DeliveryJourneyGuard::new(task_generation);

                    // Recheck (Race 3) IMMEDIATELY before text insertion: a
                    // cancel arriving during the pill-hide / sleep / settings-
                    // read window above must not paste stale/cancelled text.
                    if delivery_aborted(app_state.is_take_cancelled(task_generation), task_generation) {
                        dictation_telemetry.facts.outcome = crate::product_analytics::DictationOutcome::Cancelled;
                        log::info!(
                            "Delivery discarded before insertion (cancelled/stale gen={})",
                            task_generation
                        );
                        if let Some(ref saved) = recording_file_for_task {
                            revoke_saved_recording(&app_for_process, saved).await;
                        }
                        update_recording_state_for(&app_for_process, Some(TakeId::new(task_generation)), RecordingState::Idle, None);
                        return;
                    }

                    if transcript_ready_cue_eligible(writing_succeeded, should_deliver)
                        && !crate::recording::headless::is(task_generation)
                    {
                        let cue_committed = persist_if_current(&app_state, task_generation, || {
                            crate::commands::audio_feedback::play_audio_feedback(
                                &app_for_process,
                                crate::commands::audio_feedback::AudioFeedbackCue::TranscriptReady,
                            );
                        });
                        if cue_committed.is_none() {
                            dictation_telemetry.facts.outcome = crate::product_analytics::DictationOutcome::Cancelled;
                            log::info!(
                                "Skipped transcript-ready cue for stale/cancelled generation {}",
                                task_generation
                            );
                            if let Some(saved) = &recording_file_for_task {
                                revoke_saved_recording(&app_for_process, saved).await;
                            }
                            update_recording_state_for(&app_for_process, Some(TakeId::new(task_generation)), RecordingState::Idle, None);
                            return;
                        }
                    }

                    let polished = writing_metadata.as_ref().is_some_and(|m| m.get("original_text").is_some());
                    saved_copy.history = (cfg!(target_os = "windows") && auto_paste).then(Default::default);
                    dictation_telemetry.delivery_started();
                    let delivery = crate::recording::delivery::deliver_dictation(&app_for_process, task_generation, &final_text, polished, pre_polish_text.as_deref(), held, auto_paste, saved_copy.history.clone(), &mut dictation_telemetry).await;
                    use crate::product_analytics::DictationPaste;
                    use crate::recording::delivery::Delivery;
                    dictation_telemetry.facts.delivery_outcome = delivery.analytics_outcome();
                    let (delivered, paste, timing) = match delivery {
                        Delivery::Discarded => {
                            dictation_telemetry.facts.outcome = crate::product_analytics::DictationOutcome::Cancelled;
                            if let Some(ref saved) = recording_file_for_task {
                                revoke_saved_recording(&app_for_process, saved).await;
                            }
                            update_recording_state_for(&app_for_process, Some(TakeId::new(task_generation)), RecordingState::Idle, None);
                            return;
                        }
                        Delivery::Held => (true, DictationPaste::Skipped, None),
                        Delivery::Written { ms } => (true, DictationPaste::Skipped, Some(("direct_write", ms))),
                        Delivery::Pasted { posted, ms } => (true, if posted { DictationPaste::Succeeded } else { DictationPaste::Failed }, Some(("auto_paste", ms))),
                        Delivery::NoPermission { ms } | Delivery::PasteFailed { ms } | Delivery::PasteUncertain { ms } => (false, DictationPaste::Failed, Some(("auto_paste", ms))),
                        Delivery::Copied { ms } => (true, DictationPaste::Skipped, Some(("clipboard", ms))),
                        Delivery::CopyFailed { ms } => (false, DictationPaste::Skipped, Some(("clipboard", ms))),
                        Delivery::Returned => (true, DictationPaste::Skipped, None),
                    };
                    crate::recording::headless::since(task_generation, "stop_to_text_ms", stop_requested);
                    if delivered {
                        delivery_journey.mark_succeeded();
                        dictation_telemetry.facts.outcome = crate::product_analytics::DictationOutcome::Delivered;
                    } else {
                        delivery_journey.mark_failed();
                        dictation_telemetry.facts.outcome = crate::product_analytics::DictationOutcome::Failed;
                        crate::telemetry::capture_error("paste_failed", crate::telemetry::ErrorContext { generation: Some(task_generation), ..Default::default() });
                    }
                    dictation_telemetry.facts.paste = paste;
                    if let Some((method, insertion_ms)) = timing {
                        log::info!("transcription_stage_timing stage=insertion method={method} duration_ms={insertion_ms}");
                        record_insertion_timing(&mut writing_metadata, insertion_ms);
                    }

                    // Recheck (Race 3) IMMEDIATELY before history save: a cancel
                    // arriving during text insertion must not persist a history
                    // row (or reference a recording) for the cancelled/stale
                    // dictation. Revoke any saved audio too.
                    if !delivery.history_eligible(&app_state, task_generation) {
                        if delivery == crate::recording::delivery::Delivery::Held {
                            crate::recording::queue::recovery::dismiss_hidden(task_generation);
                        }
                        let revoked = saved_copy.revoke_unlinked_post();
                        log::info!(
                            "Delivery discarded before history save (cancelled/stale gen={})",
                            task_generation
                        );
                        if let Some(saved) = recording_file_for_task.as_ref().filter(|_| !revoked) {
                            revoke_saved_recording(&app_for_process, saved).await;
                        }
                        update_recording_state_for(&app_for_process, Some(TakeId::new(task_generation)), RecordingState::Idle, None);
                        return;
                    }

                    if delivered && writing_succeeded && !usage_hits.is_empty() {
                        let handle = app_for_process.clone();
                        tauri::async_runtime::spawn_blocking(move || crate::writing::vocabulary_usage::record(&handle, usage_hits));
                    }
                    crate::commands::ai_lifecycle::delivered_if_successful(&app_for_process, task_generation, delivery_journey.succeeded);
                    // 5. Save to history inside the take, before Idle, so the next
                    // take cannot make a delivered dictation's save stale.
                    let saved = save_transcription_with_recording_if_current(
                        app_for_process.clone(),
                        (task_generation, delivery),
                        final_text.clone(),
                        model_for_process.clone(),
                        &mut saved_copy,
                        writing_metadata.clone(),
                    )
                    .await;
                    if let Some(saved) = &saved {
                        dictation_telemetry.history_saved(saved.is_ok());
                        crate::recording::delivery::present_failure(&app_for_process, task_generation, delivery, saved.is_ok());
                    }
                    match saved {
                        Some(Ok(())) => {
                            let _ = emit_to_window(&app_for_process, "main", "history-updated", ());
                            log::debug!("Transcription saved to history successfully");
                        }
                        Some(Err(e)) => {
                            log::error!("Failed to save transcription to history: {}", e);
                            crate::telemetry::capture_error(
                                "history_save_failed",
                                crate::telemetry::ErrorContext {
                                    generation: Some(task_generation),
                                    ..Default::default()
                                },
                            );
                        }
                        None => {
                            if delivery == crate::recording::delivery::Delivery::Held {
                                crate::recording::queue::recovery::dismiss_hidden(task_generation);
                            }
                            log::info!(
                                "Skipped history save for stale/cancelled generation {}",
                                task_generation
                            );
                        }
                    }

                    // 6. Transition to idle state
                    update_recording_state_for(&app_for_process, Some(TakeId::new(task_generation)), RecordingState::Idle, None);
                })
                .await;
            }
            Err(failure) => {
                dictation_telemetry.facts.outcome = if failure.is_cancelled() {
                    crate::product_analytics::DictationOutcome::Cancelled
                } else {
                    crate::product_analytics::DictationOutcome::Failed
                };
                match &failure {
                    failure if failure.is_cancelled() => {
                        log::info!("Handling transcription cancellation");
                        // For cancellation, hide pill (only if show_pill_indicator is false) and go to Idle
                        if !crate::recording::headless::is(task_generation) && should_hide_pill(&app_for_task).await {
                            if let Err(hide_err) =
                                crate::commands::window::hide_pill_widget(app_for_task.clone())
                                    .await
                            {
                                log::error!(
                                    "Failed to hide pill window on cancellation: {}",
                                    hide_err
                                );
                            }
                        }
                        update_recording_state_for(&app_for_task, Some(TakeId::new(task_generation)), RecordingState::Idle, None);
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
                            if recording_generation_is_stale(task_generation) { return; }

                            // Only hide if show_pill_indicator is false
                            if !crate::recording::headless::is(task_generation) && should_hide_pill(&app_for_reset).await && !crate::recording::kept::has_generation(task_generation) {
                                if let Err(e) =
                                    crate::commands::window::hide_pill_widget(app_for_reset.clone())
                                        .await
                                {
                                    log::error!("Failed to hide pill window: {}", e);
                                }
                            }

                            update_recording_state_for(&app_for_reset, Some(TakeId::new(task_generation)), RecordingState::Idle, None);
                        });
                    }
                    TranscriptionFailure::Remote(remote_error) => {
                        // Remote server error - emit specific event for system notification
                        log::warn!("Remote server error: {}", remote_error);

                        let can_retry_from_history =
                            if recording_file.is_some() {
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
                                        log::error!(
                                            "Failed to save failed transcription: {}",
                                            save_err
                                        );
                                        false
                                    }
                                    None => false,
                                }
                            } else {
                                false
                            };

                        // Update pill message to guide user to History only when retry is durable
                        crate::outcome::present(&app_for_task, crate::outcome::Scope::take(task_generation), crate::outcome::Outcome::TranscribeFailed(crate::outcome::TranscribeFailed { retry_from_history: can_retry_from_history }));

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
                            if recording_generation_is_stale(task_generation) { return; }
                            if !crate::recording::headless::is(task_generation) && should_hide_pill(&app_for_reset).await && !crate::recording::kept::has_generation(task_generation) {
                                if let Err(e) =
                                    crate::commands::window::hide_pill_widget(app_for_reset.clone())
                                        .await
                                {
                                    log::error!("Failed to hide pill window: {}", e);
                                }
                            }
                            update_recording_state_for(&app_for_reset, Some(TakeId::new(task_generation)), RecordingState::Idle, None);
                        });
                    }
                    TranscriptionFailure::Local { message: e, code } => {
                        // Genuine local/cloud failure. If the recording was preserved
                        // (save_recordings on), write a retryable failed row so the user
                        // can re-transcribe from History instead of losing the dictation.
                        let can_retry_from_history =
                            if recording_file.is_some() {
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
                                        log::error!(
                                            "Failed to save failed transcription: {}",
                                            save_err
                                        );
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
                            if recording_generation_is_stale(task_generation) { return; }
                            log::debug!(
                                "Resetting from Error to Idle state after transcription failure"
                            );
                            if !crate::recording::headless::is(task_generation) && should_hide_pill(&app_for_reset).await && !crate::recording::kept::has_generation(task_generation) {
                                if let Err(e) =
                                    crate::commands::window::hide_pill_widget(app_for_reset.clone())
                                        .await
                                {
                                    log::error!("Failed to hide pill window: {}", e);
                                }
                            }
                            update_recording_state_for(&app_for_reset, Some(TakeId::new(task_generation)), RecordingState::Idle, None);
                        });
                    }
                }
            }
        }
            },
        ),
    );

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
