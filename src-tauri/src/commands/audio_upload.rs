//! File and CLI recognition, diarization and writing. Only a kept retry owns a take.
use super::*;
use crate::commands::file_transcription_cancel::{self, FILE_TRANSCRIPTION_CANCELLED};
use crate::commands::normalized_audio::{normalize_upload_audio, NormalizedTempFile};
use crate::parakeet::messages::ParakeetResponse;
use crate::transcription::error::TranscriptionError;
use crate::transcription::executor::{ensure_cloud_task_supported, watchdog_budget_for};
use crate::transcription::request::{AudioFormatHint, CancellationToken, CleanupPolicy};
use crate::transcription::TranscriptionWord;

#[derive(Debug, Clone, serde::Serialize)]
pub struct UploadDiarizationSegment {
    pub speaker_id: String,
    pub start_ms: u64,
    pub end_ms: u64,
}

#[derive(Debug, Clone, serde::Serialize)]
pub struct UploadTranscription {
    pub text: String,
    pub words: Option<Vec<TranscriptionWord>>,
    pub metadata: Option<serde_json::Value>,
}

#[derive(Debug, Clone, Default)]
pub struct CliTranscriptionOptions {
    pub writing_settings: Option<crate::writing::WritingSettings>,
    pub apply_writing: bool,
    pub force_ai_off: bool,
    pub engine_vocabulary: bool,
}

impl CliTranscriptionOptions {
    fn pipeline_overrides(&self) -> crate::writing::WritingPipelineOverrides {
        crate::writing::WritingPipelineOverrides {
            settings: self.writing_settings.clone(),
            force_ai_off: self.force_ai_off,
        }
    }
}

/// Group diarized words into speaker-attributed paragraphs.
///
/// Words with the same `speaker_id` are joined into a single paragraph prefixed
/// with `"Speaker N: "`. Words without a `speaker_id` continue the current run.
/// Paragraphs are separated by `"\n\n"`.
///
/// Token spacing is handled by [`join_tokens`]: Deepgram bare words get a space
/// inserted between them; Soniox tokens that already carry leading whitespace or
/// start with punctuation are appended as-is.
pub(crate) fn group_words_into_speaker_text(words: &[TranscriptionWord]) -> String {
    if words.is_empty() {
        return String::new();
    }

    let mut paragraphs: Vec<(Option<String>, Vec<String>)> = Vec::new();
    let mut current_speaker: Option<String> = None;
    let mut current_words: Vec<String> = Vec::new();

    for word in words {
        match &word.speaker_id {
            Some(spk) => {
                if Some(spk) != current_speaker.as_ref() && !current_words.is_empty() {
                    paragraphs.push((current_speaker.clone(), std::mem::take(&mut current_words)));
                    current_speaker = Some(spk.clone());
                } else if current_words.is_empty() {
                    current_speaker = Some(spk.clone());
                }
            }
            None => {
                // No speaker tag — treat as continuation of the current run.
            }
        }
        current_words.push(word.text.clone());
    }
    if !current_words.is_empty() {
        paragraphs.push((current_speaker, current_words));
    }

    paragraphs
        .into_iter()
        .map(|(speaker, tokens)| {
            let prefix = match speaker {
                Some(s) => format!("{s}: "),
                None => String::new(),
            };
            format!("{}{}", prefix, join_tokens(&tokens))
        })
        .collect::<Vec<_>>()
        .join("\n\n")
}

/// Join transcript tokens with spacing awareness.
///
/// - First token: leading whitespace stripped (handles Soniox leading spaces).
/// - Subsequent tokens: appended as-is if the token starts with whitespace or
///   a punctuation character; otherwise a single space is prepended.
///
/// This keeps Deepgram bare words (`"Hello"`, `"world"`) space-joined while
/// rendering Soniox pre-spaced tokens (`"How"`, `" are"`, `" you"`, `"?"`)
/// correctly without double spaces or stray spaces before punctuation.
fn join_tokens(tokens: &[String]) -> String {
    const PUNCT: &[char] = &[
        '.', ',', '!', '?', ';', ':', ')', ']', '}', '\'', '"', '\u{2026}',
    ];
    let mut out = String::new();
    for (i, token) in tokens.iter().enumerate() {
        if i == 0 {
            out.push_str(token.trim_start());
        } else if token.starts_with(|c: char| c.is_whitespace()) || token.starts_with(PUNCT) {
            out.push_str(token);
        } else {
            out.push(' ');
            out.push_str(token);
        }
    }
    out
}

fn upload_error_to_string(error: TranscriptionError) -> String {
    if error.code == TranscriptionErrorCode::Timeout {
        return error.user_message;
    }
    error.detail.unwrap_or(error.user_message)
}

#[tauri::command]
pub async fn transcribe_audio_file(
    app: AppHandle,
    file_path: String,
    model_name: String,
    model_engine: Option<String>,
    job_id: Option<String>,
    peer_binding: Option<String>,
) -> Result<UploadTranscription, String> {
    let job = file_transcription_cancel::FILE_TRANSCRIPTION.begin_for(job_id.as_deref());
    let file = route::DesktopFile::new(
        job.token(),
        model_engine.as_deref(),
        peer_binding.as_deref(),
    )?;
    let result = transcribe_audio_file_impl(
        app,
        file_path,
        model_name,
        model_engine,
        true,
        None,
        None,
        None,
        None,
        Some(file),
        None,
    )
    .await;
    if job.cancelled_by_user() {
        return Err(FILE_TRANSCRIPTION_CANCELLED.into());
    }
    result
}

#[allow(clippy::too_many_arguments)]
pub async fn transcribe_audio_file_for_cli(
    app: AppHandle,
    file_path: String,
    model_name: String,
    model_engine: Option<String>,
    language_override: Option<String>,
    audio_ctx: Option<i32>,
    speed_mode_override: Option<bool>,
    cli_options: CliTranscriptionOptions,
) -> Result<UploadTranscription, String> {
    transcribe_audio_file_impl(
        app,
        file_path,
        model_name,
        model_engine,
        false,
        language_override,
        audio_ctx,
        speed_mode_override,
        None,
        None,
        Some(cli_options),
    )
    .await
}

fn cloud_provider_supports_diarized_words(provider: crate::cloud_stt::CloudProvider) -> bool {
    matches!(
        provider,
        crate::cloud_stt::CloudProvider::Deepgram | crate::cloud_stt::CloudProvider::Soniox
    )
}

async fn maybe_return_diarized_cloud_upload(
    app: &AppHandle,
    provider: crate::cloud_stt::CloudProvider,
    model_name: &str,
    audio_path: &Path,
    language: &str,
    transcription_job: &TranscriptionJob,
    cancellation: &CancellationToken,
) -> Result<Option<TranscriptionResult>, String> {
    if !cloud_provider_supports_diarized_words(provider) {
        return Ok(None);
    }

    let budget = watchdog_budget_for(audio_path, &TimeoutPolicy::Upload);
    let transcribe = async {
        let transcribe = provider.transcribe_diarized(app, model_name, audio_path, Some(language));
        match budget {
            Some(deadline) => tokio::time::timeout(deadline, transcribe)
                .await
                .map_err(|_| "Transcription timed out".to_string())?,
            None => transcribe.await,
        }
    };
    // Network IO: dropping the request on Cancel is safe.
    let cloud_transcript = tokio::select! {
        biased;
        () = cancellation.cancelled() => return Err(FILE_TRANSCRIPTION_CANCELLED.into()),
        transcript = transcribe => transcript,
    }?;

    let result = if cloud_transcript.words.is_empty() {
        // The diarized request does not carry the translate task, so only a
        // plain transcription may be reused; translation goes to the executor.
        if transcription_job.task != crate::transcription::TranscriptionTask::Transcribe {
            return Ok(None);
        }
        TranscriptionResult::new(transcription_job, cloud_transcript.text)
    } else {
        let text = group_words_into_speaker_text(&cloud_transcript.words);
        let mut result = TranscriptionResult::new(transcription_job, text);
        result.words = Some(cloud_transcript.words);
        result
    };
    Ok(Some(result))
}

async fn process_diarized_upload(
    app: &AppHandle,
    transcription: &TranscriptionResult,
    generation: u64,
    take: Option<TakeId>,
    overrides: Option<&crate::writing::WritingPipelineOverrides>,
) -> Result<crate::writing::WritingResult, crate::writing::WritingError> {
    let words = transcription
        .words
        .as_deref()
        .expect("diarized upload has words");
    let mut runs = Vec::new();
    let mut start = 0;
    let mut speaker = words[0].speaker_id.as_deref();
    for (index, word) in words.iter().enumerate().skip(1) {
        if let Some(next) = word.speaker_id.as_deref() {
            if Some(next) != speaker {
                runs.push((start, index, speaker));
                start = index;
                speaker = Some(next);
            }
        }
    }
    runs.push((start, words.len(), speaker));
    let mut template = transcription.clone();
    template.raw_text.clear();
    template.words = None;

    let mut combined: Option<crate::writing::WritingResult> = None;
    for (start, end, speaker) in runs {
        let run_words = &words[start..end];
        let tokens: Vec<String> = run_words.iter().map(|word| word.text.clone()).collect();
        let mut run = template.clone();
        run.raw_text = join_tokens(&tokens);
        run.words = Some(run_words.to_vec());
        let mut writing = crate::writing::process_diarized_transcription_at(
            app.clone(),
            run,
            generation,
            take,
            overrides,
        )
        .await?;
        let prefix = speaker
            .map(|speaker| format!("{speaker}: "))
            .unwrap_or_default();
        writing.final_text = format!("{prefix}{}", writing.final_text);
        if let Some(result) = combined.as_mut() {
            result.final_text.push_str("\n\n");
            result.final_text.push_str(&writing.final_text);
            result.applied_operations.extend(writing.applied_operations);
            result.warnings.extend(writing.warnings);
            result.stage_timings.deterministic_ms = result
                .stage_timings
                .deterministic_ms
                .saturating_add(writing.stage_timings.deterministic_ms);
        } else {
            combined = Some(writing);
        }
    }
    let mut result = combined.expect("diarized upload has at least one speaker run");
    result.raw_text = transcription.raw_text.clone();
    Ok(result)
}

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

fn parakeet_custom_vocabulary_for_upload(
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

fn raw_cli_upload_transcription(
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
                task: transcription_job.task,
                context: RequestContext {
                    local_vocabulary: cli_options
                        .and_then(|options| options.writing_settings.clone())
                        .map(Box::new),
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

#[allow(clippy::too_many_arguments)]
pub(crate) async fn transcribe_audio_file_impl(
    app: AppHandle,
    file_path: String,
    model_name: String,
    model_engine: Option<String>,
    validate_requirements: bool,
    language_override: Option<String>,
    audio_ctx: Option<i32>,
    speed_mode_override: Option<bool>,
    retry_generation: Option<u64>,
    file: Option<route::DesktopFile>,
    cli_options: Option<CliTranscriptionOptions>,
) -> Result<UploadTranscription, String> {
    // History retries may use the original saved WAV without an executor copy.
    // Register before the first await; RAII releases on completion/error/cancel.
    let _source_lease = crate::recording::kept::protect_path(Path::new(&file_path));
    let upload_generation = retry_generation.unwrap_or_else(current_recording_generation);
    log::info!("[UPLOAD] transcribe_audio_file started");
    if validate_requirements {
        validate_recording_requirements(&app).await?;
    }

    let (transcription_result, diarized_upload) = transcribe_upload_audio(
        &app,
        &file_path,
        model_name,
        model_engine,
        language_override,
        audio_ctx,
        speed_mode_override,
        retry_generation,
        retry_generation.is_none(),
        file.as_ref(),
        cli_options.as_ref(),
    )
    .await?;
    let file_cancellation = file.map(|f| f.cancellation);
    // Cancelled while the engine finished: stop before Polish can start a paid request.
    if file_cancellation.as_ref().is_some_and(|token| {
        token.cause() == Some(crate::transcription::request::CancelCause::UserDiscard)
    }) {
        return Err(FILE_TRANSCRIPTION_CANCELLED.into());
    }
    if let Some(generation) = retry_generation {
        if delivery_aborted(
            app.state::<AppState>().is_take_cancelled(generation),
            generation,
        ) {
            return Err("Retry discarded".into());
        }
    }
    if cli_options
        .as_ref()
        .is_some_and(|options| !options.apply_writing)
    {
        return Ok(raw_cli_upload_transcription(
            &transcription_result,
            diarized_upload,
        ));
    }
    let pipeline_overrides = cli_options
        .as_ref()
        .map(CliTranscriptionOptions::pipeline_overrides);
    // Only a kept retry is a take; a plain upload never reads a take's pinned app.
    let upload_take = retry_generation.map(TakeId::new);
    let writing =
        file_transcription_cancel::writing_until_cancelled(file_cancellation.as_ref(), async {
            if diarized_upload {
                process_diarized_upload(
                    &app,
                    &transcription_result,
                    upload_generation,
                    upload_take,
                    pipeline_overrides.as_ref(),
                )
                .await
            } else {
                crate::writing::process_upload_transcription_at(
                    app.clone(),
                    transcription_result.clone(),
                    upload_generation,
                    upload_take,
                    pipeline_overrides.as_ref(),
                )
                .await
            }
        })
        .await
        .map_err(|_| FILE_TRANSCRIPTION_CANCELLED.to_string())?;
    let writing_result = match writing {
        Ok(result) => result,
        Err(crate::writing::WritingError::TranslationFailed {
            target_language, ..
        }) if retry_generation.is_some() => {
            crate::outcome::present(
                &app,
                crate::outcome::Scope::take(upload_generation),
                crate::outcome::Outcome::Note(Note::TranslateFailed),
            );
            return Ok(UploadTranscription {
                text: transcription_result.raw_text.clone(),
                words: None,
                metadata: Some(build_translation_failed_history_metadata(&target_language)),
            });
        }
        Err(error) => return Err(error.user_message()),
    };
    if let Some(error) = writing_result.ai_error.as_ref() {
        log::warn!(
            "AI polish failed with {}; returning deterministic upload text",
            ai_failure_category(error)
        );
        crate::outcome::present(
            &app,
            crate::outcome::Scope::take(upload_generation),
            crate::outcome::Outcome::Note(Note::PolishSkipped {
                reason: island::polish_reason(error),
            }),
        );
        notify_ai_polish_failure(&app, error);
        // Upload history is persisted by the frontend after this command returns non-blank text.
    }
    if retry_generation.is_some()
        && writing_result.ai_error.is_none()
        && polish_was_guarded(&writing_result)
    {
        crate::outcome::present(
            &app,
            crate::outcome::Scope::take(upload_generation),
            crate::outcome::Outcome::Note(Note::PolishSkipped {
                reason: PolishReason::Guard,
            }),
        );
    }
    let metadata = Some(build_writing_history_metadata(
        &transcription_result,
        Some(&writing_result),
    ));
    Ok(UploadTranscription {
        text: writing_result.final_text,
        words: if diarized_upload {
            transcription_result.words
        } else {
            None
        },
        metadata,
    })
}

#[tauri::command]
pub async fn diarize_audio_file(
    app: AppHandle,
    file_path: String,
    job_id: Option<String>,
) -> Result<Vec<UploadDiarizationSegment>, String> {
    // Cancellable from the dialog like the transcription before it, from
    // before its first wait.
    let job = file_transcription_cancel::FILE_TRANSCRIPTION.begin_for(job_id.as_deref());
    validate_recording_requirements(&app).await?;
    if job.cancelled_by_user() {
        return Err(FILE_TRANSCRIPTION_CANCELLED.into());
    }

    let audio_path = std::path::PathBuf::from(&file_path);
    if !audio_path.exists() {
        return Err(format!("Audio file not found: {}", file_path));
    }
    let parakeet_manager = app.state::<ParakeetManager>();
    let diarized = parakeet_manager
        .diarize(&app, audio_path, job.token().as_arc())
        .await;
    if job.cancelled_by_user() {
        return Err(FILE_TRANSCRIPTION_CANCELLED.into());
    }
    match diarized.map_err(|err| format!("Parakeet diarization failed: {}", err))? {
        ParakeetResponse::Diarization { segments } => Ok(segments
            .into_iter()
            .map(|segment| UploadDiarizationSegment {
                speaker_id: segment.speaker_id,
                start_ms: seconds_to_duration_ms(Some(segment.start)).unwrap_or_default(),
                end_ms: seconds_to_duration_ms(Some(segment.end)).unwrap_or_default(),
            })
            .collect()),
        other => Err(format!(
            "Unexpected Parakeet diarization response: {:?}",
            other
        )),
    }
}

#[cfg(test)]
mod cli {
    use super::{
        parakeet_custom_vocabulary_for_upload, raw_cli_upload_transcription,
        CliTranscriptionOptions, TranscriptionWord,
    };

    fn word(text: &str, speaker: Option<&str>) -> TranscriptionWord {
        TranscriptionWord {
            text: text.to_string(),
            start_ms: None,
            end_ms: None,
            speaker_id: speaker.map(str::to_string),
            confidence: None,
        }
    }

    fn transcription(raw_text: &str) -> crate::transcription::TranscriptionResult {
        let job = crate::transcription::TranscriptionJob {
            source: crate::transcription::TranscriptionSource::AudioFile,
            engine: "whisper".to_string(),
            model: "base".to_string(),
            spoken_language: Some("en".to_string()),
            task: crate::transcription::TranscriptionTask::Transcribe,
        };
        crate::transcription::TranscriptionResult::new(&job, raw_text.to_string())
            .with_transcript_language(Some("en".to_string()))
    }

    #[test]
    fn raw_upload_transcription_preserves_recognizer_text_and_words() {
        let raw = "um hello world .";
        let mut result = transcription(raw);
        result.words = Some(vec![word("um", None), word("hello", None)]);
        let output = raw_cli_upload_transcription(&result, true);

        assert!(!CliTranscriptionOptions::default().apply_writing);
        assert_eq!(output.text, raw);
        assert_eq!(output.words.as_ref().map(Vec::len), Some(2));
        let metadata = output
            .metadata
            .expect("raw CLI metadata keeps engine timings");
        assert_eq!(metadata["engine"], serde_json::json!("whisper"));
        assert!(metadata.get("mode").is_none());
        assert!(metadata.get("ai_applied").is_none());
    }

    #[test]
    fn parakeet_vocabulary_override_uses_settings_and_desktop_fallback_is_unset() {
        let settings = crate::writing::WritingSettings {
            custom_words: vec![crate::writing::CustomWord {
                scope: Default::default(),
                source: Default::default(),
                phrase: "Voicetypr".to_string(),
                spoken_form: None,
                language: None,
                enabled: true,
            }],
            enabled_dictionary_packs: vec!["software-dev".to_string()],
            ..crate::writing::WritingSettings::default()
        };
        let options = CliTranscriptionOptions {
            writing_settings: Some(settings),
            engine_vocabulary: true,
            ..CliTranscriptionOptions::default()
        };
        let terms = parakeet_custom_vocabulary_for_upload(Some(&options), Some("en"))
            .expect("CLI override is explicit even when empty");
        assert_eq!(terms[0].text, "Voicetypr");
        assert!(terms.iter().any(|term| term.text == "Kubernetes"));

        let empty = parakeet_custom_vocabulary_for_upload(
            Some(&CliTranscriptionOptions::default()),
            Some("en"),
        )
        .expect("CLI override suppresses the desktop settings fallback");
        assert!(empty.is_empty());
        let desktop_fallback = CliTranscriptionOptions {
            engine_vocabulary: true,
            ..CliTranscriptionOptions::default()
        };
        assert!(
            parakeet_custom_vocabulary_for_upload(Some(&desktop_fallback), Some("en")).is_none()
        );
        assert!(parakeet_custom_vocabulary_for_upload(None, Some("en")).is_none());
    }
}

#[cfg(test)]
mod diarization_tests {
    use super::{group_words_into_speaker_text, TranscriptionWord};

    fn word(text: &str, speaker: Option<&str>) -> TranscriptionWord {
        TranscriptionWord {
            text: text.to_string(),
            start_ms: None,
            end_ms: None,
            speaker_id: speaker.map(str::to_string),
            confidence: None,
        }
    }

    #[test]
    fn two_speakers_produces_two_paragraphs() {
        let words = vec![
            word("Hello", Some("Speaker 0")),
            word("world.", Some("Speaker 0")),
            word("Thanks.", Some("Speaker 1")),
        ];
        let result = group_words_into_speaker_text(&words);
        assert_eq!(result, "Speaker 0: Hello world.\n\nSpeaker 1: Thanks.");
    }

    #[test]
    fn single_speaker_produces_one_block() {
        let words = vec![
            word("Hello", Some("Speaker 0")),
            word("world.", Some("Speaker 0")),
        ];
        let result = group_words_into_speaker_text(&words);
        assert_eq!(result, "Speaker 0: Hello world.");
    }

    #[test]
    fn no_speaker_produces_single_block_without_prefix() {
        let words = vec![word("Hello", None), word("world.", None)];
        let result = group_words_into_speaker_text(&words);
        assert_eq!(result, "Hello world.");
    }

    #[test]
    fn empty_input_returns_empty_string() {
        assert_eq!(group_words_into_speaker_text(&[]), "");
    }

    #[test]
    fn words_without_speaker_continue_current_run() {
        let words = vec![
            word("Hello", Some("Speaker 0")),
            word("there", None), // no speaker → continue Speaker 0 run
            word("Goodbye.", Some("Speaker 1")),
        ];
        let result = group_words_into_speaker_text(&words);
        assert_eq!(result, "Speaker 0: Hello there\n\nSpeaker 1: Goodbye.");
    }

    #[test]
    fn three_speaker_switches() {
        let words = vec![
            word("A", Some("Speaker 0")),
            word("B", Some("Speaker 1")),
            word("C", Some("Speaker 0")),
        ];
        let result = group_words_into_speaker_text(&words);
        assert_eq!(result, "Speaker 0: A\n\nSpeaker 1: B\n\nSpeaker 0: C");
    }

    // Soniox tokens carry their own leading whitespace and punctuation.
    #[test]
    fn soniox_style_pre_spaced_tokens_no_double_space() {
        // Soniox emits tokens like "How", " are", " you", "?"
        let words = vec![
            word("How", Some("Speaker 0")),
            word(" are", Some("Speaker 0")),
            word(" you", Some("Speaker 0")),
            word("?", Some("Speaker 0")),
        ];
        let result = group_words_into_speaker_text(&words);
        assert_eq!(result, "Speaker 0: How are you?");
    }

    #[test]
    fn soniox_style_two_speakers_pre_spaced() {
        let words = vec![
            word("Hello", Some("Speaker 0")),
            word(" there", Some("Speaker 0")),
            word(".", Some("Speaker 0")),
            word("How", Some("Speaker 1")),
            word(" are", Some("Speaker 1")),
            word(" you", Some("Speaker 1")),
            word("?", Some("Speaker 1")),
        ];
        let result = group_words_into_speaker_text(&words);
        assert_eq!(result, "Speaker 0: Hello there.\n\nSpeaker 1: How are you?");
    }
}
