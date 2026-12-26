use super::super::*;
use super::diarization::process_diarized_upload;
use super::pipeline::{raw_cli_upload_transcription, transcribe_upload_audio};
use super::types::{CliTranscriptionOptions, UploadTranscription};
use crate::commands::file_transcription_cancel::{self, FILE_TRANSCRIPTION_CANCELLED};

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
    let result = transcribe_audio_file_impl(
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
    .await;
    // Before the caller prints: a closed output pipe ends the process there.
    crate::cloud_stt::assemblyai::drain_pending_deletes().await;
    result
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
