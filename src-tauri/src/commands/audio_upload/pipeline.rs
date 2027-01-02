use super::super::*;
use super::diarization::maybe_return_diarized_cloud_upload;
use super::types::{upload_error_to_string, CliTranscriptionOptions, UploadTranscription};
use crate::commands::file_transcription_cancel::FILE_TRANSCRIPTION_CANCELLED;
use crate::commands::normalized_audio::{normalize_upload_audio, NormalizedTempFile};
use crate::transcription::executor::ensure_cloud_task_supported;
use crate::transcription::request::{AudioFormatHint, CleanupPolicy};

fn uses_personal_dictation_for_upload(
    app: &AppHandle,
    cli_options: Option<&CliTranscriptionOptions>,
    retry_generation: Option<u64>,
) -> Result<bool, String> {
    let take = retry_generation.map(TakeId::new);
    match cli_options {
        Some(options) => crate::writing::job_pipeline_config_with_overrides(
            app,
            take,
            &options.pipeline_overrides(),
        )
        .map(|config| config.personal_dictation()),
        None => {
            crate::writing::job_pipeline_config(app, take).map(|config| config.personal_dictation())
        }
    }
}

pub(super) fn upload_spoken_languages(
    explicit_language: bool,
    language: &str,
    stored: Option<Vec<String>>,
) -> Vec<String> {
    if explicit_language {
        return if language.eq_ignore_ascii_case("auto") {
            Vec::new()
        } else {
            vec![language.to_string()]
        };
    }
    stored
        .filter(|spoken| !spoken.is_empty())
        .map(|spoken| crate::commands::settings::normalize_spoken_languages(spoken, language))
        .unwrap_or_else(|| vec![language.to_string()])
}

fn whisper_initial_prompt_for_upload(
    app: &AppHandle,
    cli_options: Option<&CliTranscriptionOptions>,
    language: Option<&str>,
) -> Option<String> {
    match cli_options {
        Some(options) if !options.engine_vocabulary => None,
        Some(options) => match options.writing_settings.as_ref() {
            Some(settings) => {
                crate::writing::compile_whisper_initial_prompt_for_settings(settings, language)
            }
            None => compile_whisper_initial_prompt(app, language),
        },
        None => compile_whisper_initial_prompt(app, language),
    }
}

pub(super) fn parakeet_custom_vocabulary_for_upload(
    cli_options: Option<&CliTranscriptionOptions>,
    language: Option<&str>,
) -> Option<Vec<crate::parakeet::messages::ParakeetVocabularyTerm>> {
    match cli_options {
        Some(options) if !options.engine_vocabulary => Some(Vec::new()),
        Some(options) => options
            .writing_settings
            .as_ref()
            .map(|settings| crate::writing::compile_parakeet_custom_vocabulary(settings, language)),
        None => None,
    }
}

pub(super) fn raw_cli_upload_transcription(
    transcription: &TranscriptionResult,
    diarized: bool,
) -> UploadTranscription {
    UploadTranscription {
        text: transcription.raw_text.clone(),
        words: diarized.then(|| transcription.words.clone()).flatten(),
        metadata: Some(build_writing_history_metadata(transcription, None)),
    }
}

/// Turns an audio file into the engine's text with the selected engine: no
/// writing pipeline, Polish, history or delivery.
#[allow(clippy::too_many_arguments)]
pub(crate) async fn transcribe_upload_audio(
    app: &AppHandle,
    file_path: &str,
    model_name: String,
    model_engine: Option<String>,
    language_override: Option<String>,
    audio_ctx: Option<i32>,
    speed_mode_override: Option<bool>,
    retry_generation: Option<u64>,
    diarize: bool,
    file: Option<&route::DesktopFile>,
    cli_options: Option<&CliTranscriptionOptions>,
) -> Result<(TranscriptionResult, bool), String> {
    let file_dialog = file.is_some_and(|f| !f.first_try);
    let cancellation = match retry_generation {
        Some(generation) => app.state::<AppState>().cancellation_for(generation),
        None => file.map(|f| f.cancellation.clone()).unwrap_or_default(),
    };
    // Use the provided file path directly
    let audio_path = std::path::Path::new(file_path);

    // Validate file exists
    if !audio_path.exists() {
        return Err(format!("Audio file not found: {}", file_path));
    }

    // Convert to WAV if needed
    let recordings_dir = app
        .path()
        .app_data_dir()
        .map_err(|e| e.to_string())?
        .join("recordings");

    std::fs::create_dir_all(&recordings_dir)
        .map_err(|e| format!("Failed to create recordings directory: {}", e))?;

    // No pre-conversion needed; the normalizer can read most formats directly.
    let wav_path = audio_path.to_path_buf();
    log::info!("[UPLOAD] Input ready");

    // Resolve engine (whisper/parakeet/cloud) for the requested model
    if let Some(peer) = file.and_then(|f| f.peer.as_ref()) {
        peer.check_selected_peer(app).await?;
    }
    let resolved = resolve_engine_for_model(app, &model_name, model_engine.as_deref()).await;
    let engine_selection = match resolved {
        Ok(remote @ ActiveEngineSelection::Remote { .. }) => remote,
        _ if (retry_generation.is_some() || file.is_some()) && model_engine.is_none() => {
            return Err(crate::recording::origin::REFUSED.into());
        }
        other => other?,
    };
    log::info!(
        "[UPLOAD] Engine resolved to: {}",
        engine_selection.engine_name()
    );

    // Get language and translation settings
    let store = app.store("settings").map_err(|e| e.to_string())?;
    let legacy_speech_language = store
        .get("language")
        .and_then(|v| v.as_str().map(|s| s.to_string()))
        .unwrap_or_else(|| "en".to_string());
    let legacy_translate_to_english = store
        .get("translate_to_english")
        .and_then(|v| v.as_bool())
        .unwrap_or(false);
    let explicit_language = language_override.is_some();
    let language = language_override.unwrap_or_else(|| {
        store
            .get("speech_language")
            .and_then(|v| v.as_str().map(|s| s.to_string()))
            .unwrap_or(legacy_speech_language)
    });
    let stored_transcription_task = store
        .get("transcription_task")
        .and_then(|v| v.as_str().map(|s| s.to_string()));
    let transcription_task = resolve_transcription_task_for_audio(
        uses_personal_dictation_for_upload(app, cli_options, retry_generation)?,
        legacy_translate_to_english,
        stored_transcription_task.as_deref(),
    )?;
    let translate_to_english = task_uses_translate_to_english(&transcription_task);

    let language = crate::commands::speech_language::language_for_source(
        app,
        engine_selection.engine_name(),
        engine_selection.model_name(),
        &language,
    );
    let stored_spoken_languages = store
        .get("spoken_languages")
        .and_then(|value| serde_json::from_value::<Vec<String>>(value).ok());
    let spoken_languages =
        upload_spoken_languages(explicit_language, &language, stored_spoken_languages);

    log::info!(
        "[LANGUAGE] transcribe_audio_file using language: {}, transcription_task={}, translate: {}",
        language,
        transcription_task,
        translate_to_english
    );

    let transcription_job = build_transcription_job(
        if retry_generation.is_some() {
            TranscriptionSource::DesktopRecording
        } else {
            TranscriptionSource::AudioFile
        },
        engine_selection.engine_name().to_string(),
        engine_selection.model_name().to_string(),
        Some(language.clone()),
        translate_to_english,
    );

    let mut diarized_upload = false;
    let transcription_result = if let ActiveEngineSelection::Remote {
        server_id,
        host,
        port,
        fingerprint,
        plaintext_allowed,
        password,
        ..
    } = &engine_selection
    {
        // Normalize to Whisper contract (16k mono s16 WAV) for remote transcription
        log::debug!("[UPLOAD] Normalizing to Whisper WAV for remote transcription...");
        let normalized_file = normalize_upload_audio(&recordings_dir, &wav_path).await?;
        log::info!("[UPLOAD] Normalized WAV ready");

        log::info!("🌐 [Remote Upload] Starting transcription");

        let audio_data = std::fs::read(normalized_file.path())
            .map_err(|e| format!("Failed to read audio file: {}", e))?;

        let audio_size_kb = audio_data.len() as f64 / 1024.0;
        log::info!("🌐 [Remote Upload] Sending {:.1} KB audio", audio_size_kb);

        let server_conn = RemoteServerConnection::new(host.clone(), *port, password.clone())
            .with_trust(fingerprint.clone(), *plaintext_allowed);

        let origin = retry_generation
            .map(crate::recording::origin::Origin::for_take)
            .or_else(|| file.and_then(|f| f.peer.clone()));
        if let Some(origin) = &origin {
            origin.check_peer(app, server_id, host, *port).await?;
            if cancellation.is_cancelled() {
                return Err(FILE_TRANSCRIPTION_CANCELLED.into());
            }
        }
        let request_context = crate::commands::remote::recording_request_context(
            app,
            server_id,
            transcription_job.spoken_language.as_deref(),
            origin.as_ref(),
        )
        .await?;

        let (request, timeout_ms) = lan::build_request(
            RemoteTimeoutSource::Upload,
            normalized_file.path(),
            audio_data,
            Some(&transcription_job),
            request_context,
        );
        if let Some(origin) = &origin {
            origin.check_peer(app, server_id, host, *port).await?;
        }

        let response = tokio::select! {
            biased;
            () = cancellation.cancelled() => return Err(FILE_TRANSCRIPTION_CANCELLED.into()),
            response = client::transcribe_audio(&server_conn, request, timeout_ms) => response,
        }
        .map_err(|e| {
            log::warn!("🌐 [Remote Upload] Remote transcription FAILED: {}", e);
            e.to_string()
        })?;

        log::info!(
            "🌐 [Remote Upload] Transcription COMPLETED: {} chars received",
            response.text.len()
        );

        build_remote_transcription_result(&transcription_job, response)
    } else {
        let mut _executor_audio_guard: Option<NormalizedTempFile> = None;
        let mut cloud_result = None;
        let (executor_audio_path, format_hint) = match &engine_selection {
            ActiveEngineSelection::Cloud {
                provider,
                model_name,
            } => {
                ensure_cloud_task_supported(
                    *provider,
                    translate_to_english,
                    TranscriptionSource::AudioFile,
                )
                .map_err(upload_error_to_string)?;
                let normalized_file = normalize_upload_audio(&recordings_dir, &wav_path).await?;
                if file.is_some() {
                    route::check_file_cloud(app, model_engine.as_deref(), *provider).await?;
                }
                if diarize {
                    let attempt = maybe_return_diarized_cloud_upload(
                        app,
                        *provider,
                        model_name,
                        normalized_file.path(),
                        &language,
                        &spoken_languages,
                        &transcription_job,
                        &cancellation,
                    );
                    cloud_result = if file.is_some() {
                        route::guard_submissions(app, *provider, &cancellation, attempt).await?
                    } else {
                        attempt.await?
                    };
                }
                let path = normalized_file.path().to_path_buf();
                _executor_audio_guard = Some(normalized_file);
                (path, Some(AudioFormatHint::Wav))
            }
            _ => (wav_path.clone(), None),
        };
        if let Some(result) = cloud_result {
            diarized_upload = result.words.is_some();
            result
        } else {
            let engine = ProviderEngine::from_engine_str(engine_selection.engine_name())
                .ok_or_else(|| {
                    format!(
                        "Unknown transcription engine: {}",
                        engine_selection.engine_name()
                    )
                })?;
            let initial_prompt =
                if matches!(engine_selection, ActiveEngineSelection::Whisper { .. }) {
                    whisper_initial_prompt_for_upload(app, cli_options, Some(&language))
                } else {
                    None
                };
            let parakeet_custom_vocabulary =
                parakeet_custom_vocabulary_for_upload(cli_options, Some(&language));
            let request = TranscriptionRequest {
                source: TranscriptionSource::AudioFile,
                audio: TranscriptionAudio::Path {
                    path: executor_audio_path,
                    format_hint,
                    cleanup: CleanupPolicy::CallerOwns,
                },
                engine: EngineSelection::Explicit {
                    engine,
                    model: engine_selection.model_name().to_string(),
                },
                spoken_language: Some(language.clone()),
                spoken_languages: spoken_languages.clone(),
                task: transcription_job.task,
                context: RequestContext {
                    local_vocabulary: match cli_options {
                        Some(options)
                            if engine == ProviderEngine::TinyAsr && !options.engine_vocabulary =>
                        {
                            Some(Box::default())
                        }
                        _ => cli_options
                            .and_then(|options| options.writing_settings.clone())
                            .map(Box::new),
                    },
                    ..Default::default()
                },
                timeout: TimeoutPolicy::Upload,
                cancellation: cancellation.clone(),
                initial_prompt,
                parakeet_custom_vocabulary,
                audio_ctx,
                speed_mode_override,
                queue_wait: if let (Some(generation), ActiveEngineSelection::Cloud { .. }) =
                    (retry_generation, &engine_selection)
                {
                    QueueWait::Take(generation)
                } else if file_dialog
                    || (file.is_some()
                        && matches!(engine_selection, ActiveEngineSelection::Cloud { .. }))
                {
                    QueueWait::FileDialog
                } else {
                    QueueWait::Counted
                },
            };
            transcribe_with_app(app, request)
                .await
                .map_err(upload_error_to_string)?
        }
    };

    log::info!(
        "[UPLOAD] Completed transcription, {} characters",
        transcription_result.raw_text.len()
    );
    Ok((transcription_result, diarized_upload))
}
