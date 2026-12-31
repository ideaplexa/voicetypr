//! Speech-evidence gating, engine selection, and local audio preparation for a stopped take.
use super::super::*;
use crate::commands::audio::route::TakeRoute;
use crate::recording::finalizer::TakeFinalizer;
use crate::recording::queue::Ticket;

pub(super) struct PreparationInput {
    pub app: AppHandle,
    pub task_generation: u64,
    pub ticket: Option<Ticket>,
    pub audio_path: PathBuf,
    pub capture_metrics: Option<crate::audio::recorder::CaptureAudioMetrics>,
    pub mic_dropped: bool,
    pub route: Option<TakeRoute>,
    pub dictation_telemetry: DictationCompletionGuard,
    pub finalizer: TakeFinalizer<tauri::Wry>,
}

pub(super) struct PreparedTranscription {
    pub low_speech_probability: bool,
    pub config: RecordingConfig,
    pub engine_selection: ActiveEngineSelection,
    pub speech_evidence_attempt: SpeechEvidenceAttempt,
    pub audio_path: PathBuf,
    pub whisper_pcm: Option<voicetypr_speech::SealedCapture>,
    pub ticket: Option<Ticket>,
    pub dictation_telemetry: DictationCompletionGuard,
    pub finalizer: TakeFinalizer<tauri::Wry>,
}

pub(super) enum PreparationOutcome {
    Ready(Box<PreparedTranscription>),
    Finished(Result<String, String>),
}

pub(super) async fn prepare_transcription(input: PreparationInput) -> PreparationOutcome {
    let PreparationInput {
        app,
        task_generation,
        ticket,
        audio_path,
        capture_metrics,
        mic_dropped,
        route,
        mut dictation_telemetry,
        finalizer,
    } = input;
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
            return PreparationOutcome::Finished(Ok(String::new()));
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
            RecoveryKind::NoAudio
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
        return PreparationOutcome::Finished(Ok(String::new()));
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
            return PreparationOutcome::Finished(Err("Recording configuration unavailable".into()));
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
            return PreparationOutcome::Finished(
                crate::recording::kept::refuse_unavailable_destination(
                    &app,
                    &audio_path,
                    task_generation,
                    ticket,
                    same_peer_failure,
                    dictation_telemetry,
                )
                .await,
            );
        }
    } else {
        match stop::select_direct_engine(&app, &config, task_generation).await {
            Ok(engine) => engine,
            Err(missing) => {
                dictation_telemetry.fail(missing.reason);
                finalizer.settled();
                return PreparationOutcome::Finished(
                    refuse_missing_engine(
                        &app,
                        &audio_path,
                        task_generation,
                        &missing.title,
                        &missing.message,
                        ticket,
                        dictation_telemetry,
                    )
                    .await,
                );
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
    let (audio_path, whisper_pcm, low_speech_probability) = match &engine_selection {
        ActiveEngineSelection::Cloud { provider, .. } => {
            log::info!(
                "[RECORD] {} selected — skipping normalization",
                provider.display_name()
            );
            (audio_path, None, false)
        }
        ActiveEngineSelection::Remote { .. } => {
            log::info!("[RECORD] Remote server selected — skipping normalization");
            (audio_path, None, false)
        }
        _ => {
            let normalization_started = std::time::Instant::now();
            let whisper = matches!(engine_selection, ActiveEngineSelection::Whisper { .. });
            let tdt = crate::parakeet::models::is_v3_family(engine_selection.model_name());
            let prepared = match stop::prepare_local_audio(&audio_path, whisper, tdt).await {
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
                    return PreparationOutcome::Finished(Err(
                        "Audio normalization failed".to_string()
                    ));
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
                return PreparationOutcome::Finished(Ok("".to_string()));
            }

            (
                normalized_path,
                prepared.pcm,
                prepared.low_speech_probability,
            )
        }
    };
    PreparationOutcome::Ready(Box::new(PreparedTranscription {
        config,
        engine_selection,
        speech_evidence_attempt,
        low_speech_probability,
        audio_path,
        whisper_pcm,
        ticket,
        dictation_telemetry,
        finalizer,
    }))
}
