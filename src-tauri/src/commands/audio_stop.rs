//! Recognition phases for a stopped take. The command owns the queue ticket,
//! finalizer, capture lease, and completion guard throughout.
use super::*;

#[path = "audio_stop_front_door.rs"]
mod front_door;

pub(super) struct MissingEngine {
    pub title: String,
    pub message: String,
    pub reason: crate::commands::dictation_telemetry::FailureReason,
}

impl MissingEngine {
    fn new(title: impl Into<String>, message: impl Into<String>) -> Self {
        Self {
            title: title.into(),
            message: message.into(),
            reason: crate::commands::dictation_telemetry::FailureReason::EngineNotReady,
        }
    }

    fn cloud_key(title: impl Into<String>, message: impl Into<String>) -> Self {
        Self {
            title: title.into(),
            message: message.into(),
            reason: crate::commands::dictation_telemetry::FailureReason::CloudKeyMissing,
        }
    }
}

/// Keep refusal, recovery and ticket ownership at the stop command.
pub(super) async fn select_direct_engine(
    app: &AppHandle,
    config: &RecordingConfig,
    task_generation: u64,
) -> Result<ActiveEngineSelection, MissingEngine> {
    Ok(match config.current_engine.as_str() {
        "tinyasr" => ActiveEngineSelection::TinyAsr,
        "parakeet" => {
            if config.current_model.is_empty() {
                return Err(MissingEngine::new(
                    "No Parakeet model selected",
                    "Please select a Parakeet model before recording.",
                ));
            }

            let parakeet_manager = app.state::<ParakeetManager>();
            let models = parakeet_manager.list_models();
            if let Some(status) = models.into_iter().find(|m| m.name == config.current_model) {
                if !status.downloaded {
                    return Err(MissingEngine::new(
                        "Selected Parakeet model is not downloaded",
                        "Please download the selected Parakeet model before recording.",
                    ));
                }
            } else {
                return Err(MissingEngine::new(
                    "Selected Parakeet model is not available",
                    "The selected Parakeet model is unavailable. Please download it again.",
                ));
            }

            ActiveEngineSelection::Parakeet {
                model_name: config.current_model.clone(),
            }
        }
        engine if crate::cloud_stt::CloudProvider::from_id(engine).is_some() => {
            let provider = crate::cloud_stt::CloudProvider::from_id(engine).unwrap();
            if config.current_model.is_empty() {
                return Err(MissingEngine::new(
                    "No cloud transcription model configured",
                    "Please choose a cloud transcription model from Transcription before recording.",
                ));
            }

            if !crate::secure_store::secure_has(app, provider.key_name()).unwrap_or(false) {
                return Err(MissingEngine::cloud_key(
                    format!("{} key not configured", provider.display_name()),
                    format!(
                        "Please configure your {} key in Transcription before recording.",
                        provider.display_name()
                    ),
                ));
            }

            ActiveEngineSelection::Cloud {
                provider,
                model_name: config.current_model.clone(),
            }
        }
        _ => return select_whisper(app, config, task_generation).await,
    })
}

async fn select_whisper(
    app: &AppHandle,
    config: &RecordingConfig,
    task_generation: u64,
) -> Result<ActiveEngineSelection, MissingEngine> {
    let whisper_manager = app.state::<AsyncRwLock<WhisperManager>>();
    let mut downloaded_models = whisper_manager.read().await.get_downloaded_model_names();
    let any_downloaded = !downloaded_models.is_empty();
    crate::recognition::filter_whisper_dictation_candidates(
        app,
        &mut downloaded_models,
        &config.current_model,
        &config.speech_language,
    )
    .await;

    if downloaded_models.is_empty() {
        let (title, message) = if any_downloaded {
            (
                "Selected model unavailable",
                "The selected model is unavailable.",
            )
        } else {
            (
                "No speech recognition models installed",
                "Please download at least one speech recognition model from Transcription to use Voicetypr.",
            )
        };
        return Err(MissingEngine::new(title, message));
    }

    log_start("MODEL_SELECTION");
    log_with_context(
        log::Level::Debug,
        "Selecting model",
        &[(
            "available_count",
            downloaded_models.len().to_string().as_str(),
        )],
    );

    let configured_model = if !config.current_model.is_empty() {
        Some(config.current_model.clone())
    } else {
        None
    };

    let chosen_model = if let Some(configured_model) = configured_model {
        if downloaded_models.contains(&configured_model) {
            log_model_operation("SELECTION", &configured_model, "CONFIGURED_AVAILABLE", None);
            configured_model
        } else {
            let models_by_size = whisper_manager.read().await.get_models_by_size();
            let fallback_model =
                select_best_fallback_model(&downloaded_models, &configured_model, &models_by_size);

            log_model_operation(
                "FALLBACK",
                &fallback_model,
                "SELECTED",
                Some(&{
                    let mut ctx = std::collections::HashMap::new();
                    ctx.insert("requested".to_string(), configured_model.clone());
                    ctx.insert("reason".to_string(), "configured_not_available".to_string());
                    ctx
                }),
            );

            crate::commands::dictation_telemetry::engine_fallback(
                task_generation,
                crate::commands::dictation_telemetry::EngineFallback::Model,
            );
            crate::outcome::present(
                app,
                crate::outcome::Scope::take(task_generation),
                crate::outcome::Outcome::Note(Note::ModelFallback {
                    engine_short: crate::pill::context::engine_short_name(
                        &configured_model,
                        "whisper",
                    ),
                    alt_engine_short: crate::pill::context::engine_short_name(
                        &fallback_model,
                        "whisper",
                    ),
                }),
            );

            fallback_model
        }
    } else {
        let models_by_size = whisper_manager.read().await.get_models_by_size();
        let best_model = select_best_fallback_model(&downloaded_models, "", &models_by_size);

        log_model_operation(
            "AUTO_SELECTION",
            &best_model,
            "SELECTED",
            Some(&{
                let mut ctx = std::collections::HashMap::new();
                ctx.insert("reason".to_string(), "no_model_configured".to_string());
                ctx.insert("strategy".to_string(), "best_available".to_string());
                ctx
            }),
        );

        best_model
    };

    let model_path = whisper_manager.read().await.get_model_path(&chosen_model);
    let Some(model_path) = model_path else {
        return Err(MissingEngine::new(
            "Selected model unavailable",
            "The selected model is unavailable.",
        ));
    };

    Ok(ActiveEngineSelection::Whisper {
        model_name: chosen_model,
        model_path,
    })
}

/// Select the best fallback model based on available models
/// Prioritizes models by size (smaller to larger for better performance)
fn select_best_fallback_model(
    available_models: &[String],
    requested: &str,
    model_priority: &[String],
) -> String {
    // First try to find a model similar to the requested one
    if !requested.is_empty() {
        // If requested "large-v3", try other large variants first
        for model in available_models {
            if model.starts_with(requested.split('-').next().unwrap_or(requested)) {
                return model.clone();
            }
        }
    }

    // Otherwise use priority order from WhisperManager
    for priority_model in model_priority {
        if available_models.contains(priority_model) {
            return priority_model.clone();
        }
    }

    // If no priority model found, return first available
    available_models.first().cloned().unwrap_or_else(|| {
        log::error!("No models available for fallback selection");
        // This should never happen as we check for empty models before calling this function
        // But return a default to prevent panic
        "base.en".to_string()
    })
}

pub(crate) struct PreparedAudio {
    pub low_speech_probability: bool,
    pub path: PathBuf,
    pub metrics: Option<crate::audio::normalizer::NormalizationMetrics>,
    pub pcm: Option<voicetypr_speech::SealedCapture>,
}

/// On failure the stop owner removes the partial output after recovery.
pub(crate) async fn prepare_local_audio(
    audio_path: &Path,
    whisper: bool,
    tdt: bool,
) -> Result<PreparedAudio, PathBuf> {
    // Normalize captured audio to Whisper contract (WAV PCM s16, mono, 16k):
    // try in-process first (off the async runtime), fall back to the streaming decoder.
    let parent_dir = audio_path
        .parent()
        .map(|p| p.to_path_buf())
        .unwrap_or_else(|| std::path::Path::new(".").to_path_buf());

    let input = audio_path.to_owned();
    let dir = parent_dir.clone();
    let in_proc = tokio::task::spawn_blocking(move || {
        crate::audio::normalizer::normalize_for_local_engine(&input, &dir, whisper, tdt)
    })
    .await;
    let reason = match in_proc {
        Ok(Ok(normalized)) => {
            return Ok(PreparedAudio {
                low_speech_probability: normalized.low_speech_probability,
                path: normalized.path,
                metrics: Some(normalized.metrics),
                pcm: normalized.pcm,
            })
        }
        Ok(Err(_)) => "normalizer error",
        Err(e) if e.is_panic() => "task panicked",
        Err(_) => "task cancelled",
    };
    log::warn!(
        "In-process audio normalization failed; falling back to streaming decode (reason={})",
        reason
    );
    let ts = chrono::Local::now().format("%Y%m%d_%H%M%S");
    let path = parent_dir.join(format!("normalized_{}.wav", ts));
    if crate::audio::decode::normalize_to_wav_async(audio_path.to_owned(), path.clone())
        .await
        .is_err()
    {
        return Err(path);
    }
    Ok(PreparedAudio {
        path,
        low_speech_probability: false,
        metrics: None,
        pcm: None,
    })
}

/// Push-to-talk and toggle share the same half-second floor. An unreadable
/// WAV is not evidence that the take was too short.
pub(super) fn too_short(normalized_path: &Path) -> Option<&'static str> {
    let reader = hound::WavReader::open(normalized_path).ok()?;
    let spec = reader.spec();
    let frames = reader.duration() / spec.channels as u32;
    let duration = frames as f32 / spec.sample_rate as f32;
    log_with_context(
        log::Level::Info,
        "NORMALIZED_AUDIO",
        &[
            ("sample_rate", spec.sample_rate.to_string().as_str()),
            ("channels", spec.channels.to_string().as_str()),
            ("bits", spec.bits_per_sample.to_string().as_str()),
            ("duration_s", format!("{:.2}", duration).as_str()),
        ],
    );
    (duration < 0.5).then_some("0.5")
}

pub(super) fn desktop_job(
    app: &AppHandle,
    engine_selection: &ActiveEngineSelection,
    config: &RecordingConfig,
    task_generation: u64,
) -> Result<TranscriptionJob, String> {
    // Resolved against the engine this take actually uses, from the user's
    // own choice, and kept on the take for the outcome model to present.
    let language_resolution = crate::commands::speech_language::resolve_for_source(
        app,
        engine_selection.engine_name(),
        engine_selection.model_name(),
        config.language.requested(),
    );
    crate::recording::take::set_language(
        crate::recording::take::TakeId::new(task_generation),
        language_resolution.clone(),
    );
    let language = if config.speech_language.is_empty() {
        None
    } else {
        Some(
            language_resolution
                .used()
                .unwrap_or(config.language.requested())
                .to_string(),
        )
    };
    let transcription_task =
        crate::writing::job_pipeline_config(app, Some(TakeId::new(task_generation)))
            .map(|config| config.personal_dictation())
            .and_then(|personal| {
                resolve_transcription_task_for_audio(
                    personal,
                    false,
                    Some(config.transcription_task.as_str()),
                )
            })?;
    let translate_to_english = task_uses_translate_to_english(&transcription_task);

    let engine_label = engine_selection.engine_name().to_string();
    let selected_model_name = engine_selection.model_name().to_string();

    log::info!("Transcription route: {}", engine_selection.route());
    log::info!(
        "[LANGUAGE] stop_recording: language={:?}, transcription_task={}, translate={}",
        language.as_deref(),
        transcription_task,
        translate_to_english
    );

    Ok(build_transcription_job(
        TranscriptionSource::DesktopRecording,
        engine_label,
        selected_model_name,
        language,
        translate_to_english,
    ))
}

/// Build a [`TranscriptionRequest`] for the desktop record→insert hot path from an
/// already-resolved [`ActiveEngineSelection`]. The desktop owns History and cleanup;
/// the executor enforces the watchdog, Whisper retries and normalization.
pub(crate) fn build_desktop_transcription_request(
    app: &AppHandle,
    active: &ActiveEngineSelection,
    job: &TranscriptionJob,
    audio: TranscriptionAudio,
    spoken_languages: &[String],
    generation: u64,
) -> Result<TranscriptionRequest, TranscriptionFailure> {
    let engine = ProviderEngine::from_engine_str(active.engine_name()).ok_or_else(|| {
        TranscriptionFailure::local(format!(
            "Unknown transcription engine: {}",
            active.engine_name()
        ))
    })?;
    let spoken_language = job.spoken_language.clone();
    let initial_prompt = if matches!(active, ActiveEngineSelection::Whisper { .. }) {
        crate::writing::vocabulary_scope::whisper(app, generation, spoken_language.as_deref())
    } else {
        None
    };
    let cancellation = app.state::<AppState>().cancellation_for(generation);

    Ok(TranscriptionRequest {
        source: TranscriptionSource::DesktopRecording,
        audio,
        engine: EngineSelection::Explicit {
            engine,
            model: active.model_name().to_string(),
        },
        spoken_language,
        spoken_languages: spoken_languages.to_vec(),
        task: job.task,
        context: RequestContext::default(),
        timeout: TimeoutPolicy::Interactive,
        cancellation,
        initial_prompt,
        parakeet_custom_vocabulary: None,
        audio_ctx: None,
        speed_mode_override: None,
        queue_wait: QueueWait::Take(generation),
    })
}

/// A usable WS final is authoritative only for plain transcription. Missing
/// finals and translations take the same executor path as other direct jobs.
#[allow(clippy::too_many_arguments)]
pub(super) async fn recognize(
    app: &AppHandle,
    engine: &ActiveEngineSelection,
    job: &TranscriptionJob,
    path: &Path,
    whisper_pcm: Option<voicetypr_speech::SealedCapture>,
    generation: u64,
    _stop_requested: Instant,
    config: &RecordingConfig,
    telemetry: &mut DictationCompletionGuard,
) -> Result<TranscriptionResult, TranscriptionFailure> {
    if let ActiveEngineSelection::Remote {
        server_id,
        host,
        port,
        fingerprint,
        plaintext_allowed,
        password,
        ..
    } = engine
    {
        let server = RemoteServerConnection::new(host.clone(), *port, password.clone())
            .with_trust(fingerprint.clone(), *plaintext_allowed);
        return lan::transcribe_live(app, server_id, server, job, path, generation).await;
    }

    let plan = front_door::take_plan(app, engine, config, generation);
    if plan.live_cross_engine() {
        if let Some(result) =
            front_door::take_cross_live_final(app, engine, job, path, generation, &plan).await
        {
            return result;
        }
    }
    let job = match front_door::pre_decode(
        app,
        engine,
        job,
        path,
        whisper_pcm.as_ref(),
        generation,
        config,
        &plan,
    )
    .await
    {
        front_door::PreDecode::Continue(job) => job,
        front_door::PreDecode::Done(result) => return result,
    };

    let mut ws_text = None;
    if let ActiveEngineSelection::Cloud { provider, .. } = engine {
        if provider.can_stream() && job.task == crate::transcription::TranscriptionTask::Transcribe
        {
            let ws_final = take_cloud_ws_final(generation, *provider).await;
            telemetry.facts.transport = dictation_transport(
                engine,
                crate::commands::dictation_telemetry::ws_attempt(
                    generation,
                    *provider,
                    ws_final.is_some(),
                ),
            );
            ws_text = ws_final;
        }
    }
    cloud_ws::resolve_or_upload(&job, ws_text, async || {
        let audio = TranscriptionAudio::desktop(path.to_owned(), whisper_pcm.clone());
        let request = build_desktop_transcription_request(
            app,
            engine,
            &job,
            audio,
            &config.spoken_languages,
            generation,
        )?;
        transcribe_with_app(app, request)
            .await
            .map_err(desktop_failure_from_transcription_error)
    })
    .await
}

/// Cancelled dictations leave the journey cancelled and never report a failure.
pub(super) fn finish_decode(
    mut journey: DecodeJourneyGuard,
    engine: &ActiveEngineSelection,
    result: &Result<TranscriptionResult, TranscriptionFailure>,
    started: Instant,
    generation: u64,
    telemetry: &mut DictationCompletionGuard,
) {
    if matches!(result, Err(failure) if failure.is_cancelled()) {
        return;
    }
    if let Ok(result) = result {
        // Front-door routing can bind another engine or language to the
        // accepted transcript. The decode journey and aggregate dictation facts
        // belong to the engine that actually produced it.
        if let Some(kind) = dictation_engine_kind_from_id(&result.engine) {
            journey.set_engine(kind);
            telemetry.facts.engine = kind;
            telemetry.facts.model = result.model.clone();
        }
    }
    journey.set_outcome(result.is_ok());
    if let Err(failure) = result {
        let backend = if matches!(engine, ActiveEngineSelection::Whisper { .. }) {
            crate::whisper::transcriber::attempt_backend()
        } else {
            None
        };
        let class = transcription_failure_class(failure);
        telemetry.engine_failed(&class, transcription_failure_message(failure));
        crate::telemetry::capture_transcription_failure(
            engine_kind_label(engine),
            &engine_model_label(engine),
            backend,
            &class,
            Some(started.elapsed().as_millis() as u64),
            generation,
        );
    }
}
