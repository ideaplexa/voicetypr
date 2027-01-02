use std::sync::atomic::AtomicBool;
use std::sync::Arc;
use std::time::Instant;

use tauri::{AppHandle, Manager};

use crate::parakeet::manager::{ParakeetManager, ParakeetTranscriptionOptions};
use crate::parakeet::messages::ParakeetResponse;
use crate::secure_store::secure_get;
use crate::transcription::engines::{
    parakeet_segments_to_transcription_segments, transcribe_whisper_with_acceleration,
    ActiveEngineSelection,
};
use crate::transcription::error::{
    from_local_engine_string, from_stt_error, TranscriptionError, TranscriptionErrorCode,
};
use crate::transcription::input::PreparedInput;
use crate::transcription::request::{QueueWait, TranscriptionRequest};
use crate::transcription::{
    TranscriptionJob, TranscriptionResult, TranscriptionSource, TranscriptionTask,
};

use super::cloud::{cloud_transcription_result, ensure_cloud_task_supported};
use super::execute_cloud_attempt;
use super::policy::{cancelled, tell_if_slow};
use super::PARAKEET_PREPARING_AFTER;

/// The take this request belongs to, when it is a desktop dictation.
fn take_generation(request: &TranscriptionRequest) -> Option<u64> {
    match request.queue_wait {
        QueueWait::Take(generation) => Some(generation),
        QueueWait::Counted | QueueWait::FileDialog => None,
    }
}

pub(super) async fn route_once(
    app: &AppHandle,
    active: &ActiveEngineSelection,
    job: &TranscriptionJob,
    input: &PreparedInput<'_>,
    request: &TranscriptionRequest,
) -> Result<TranscriptionResult, TranscriptionError> {
    #[cfg(all(target_os = "windows", target_arch = "x86_64"))]
    if let (ActiveEngineSelection::Parakeet { .. }, QueueWait::Take(generation)) =
        (active, request.queue_wait)
    {
        // Boxed: inline, a second engine future would triple this future and
        // every command future that nests it, past the main thread's stack.
        let (result, cold_load) = Box::pin(crate::parakeet::onnx::resident::measure_cold_load(
            route_engine(app, active, job, input, request),
        ))
        .await;
        if let Some(cold_load) = cold_load {
            cold_load.record(generation);
        }
        return result;
    }
    route_engine(app, active, job, input, request).await
}

pub(crate) fn parakeet_options<R: tauri::Runtime>(
    app: &AppHandle<R>,
    model_name: &str,
    request: &TranscriptionRequest,
    translate: bool,
    cancel_flag: Option<Arc<AtomicBool>>,
) -> ParakeetTranscriptionOptions {
    let mut options =
        ParakeetTranscriptionOptions::new(request.spoken_language.clone(), translate, cancel_flag);
    options.custom_vocabulary = crate::writing::parakeet_vocabulary_for_request(
        app,
        model_name,
        request.spoken_language.as_deref(),
        request.parakeet_custom_vocabulary.as_deref(),
        take_generation(request),
    );
    options
}

pub(super) async fn route_engine(
    app: &AppHandle,
    active: &ActiveEngineSelection,
    job: &TranscriptionJob,
    input: &PreparedInput<'_>,
    request: &TranscriptionRequest,
) -> Result<TranscriptionResult, TranscriptionError> {
    use crate::commands::dictation_telemetry::{self as telemetry, FailureReason, Stage};
    let source = request.source;
    let language = request.spoken_language.as_deref();
    let translate = matches!(request.task, TranscriptionTask::TranslateToEnglish);

    match active {
        ActiveEngineSelection::TinyAsr => {
            super::tinyasr::run(app, job, input, request, take_generation(request)).await
        }
        ActiveEngineSelection::Whisper { model_path, .. } => {
            let token = request.cancellation.clone();
            let output = transcribe_whisper_with_acceleration(
                app,
                model_path,
                input,
                language,
                translate,
                request.initial_prompt.as_deref(),
                request.audio_ctx,
                request.speed_mode_override,
                request.cancellation.as_arc(),
                take_generation(request),
                move || token.is_cancelled(),
            )
            .await
            .map_err(|e| from_local_engine_string(&e, source))?;
            if let Some(generation) = take_generation(request) {
                telemetry::stage(generation, Stage::Inference, output.timings.inference_ms);
            }

            let mut result = TranscriptionResult::new(job, output.raw_text)
                .with_transcript_language(output.transcript_language)
                .with_segments(output.segments)
                .with_audio_duration_ms(Some(output.audio_duration_ms))
                .with_processing_duration_ms(Some(output.processing_duration_ms));
            result.whisper_style_hint_sent = request
                .initial_prompt
                .as_deref()
                .is_some_and(|prompt| prompt.starts_with(crate::writing::WHISPER_STYLE_HINT));
            let result = if matches!(source, TranscriptionSource::AudioFile) {
                result.with_span_timings_ms(serde_json::json!({
                    "preprocessing": output.timings.preprocessing_ms,
                    "inference": output.timings.inference_ms,
                    "extraction": output.timings.extraction_ms,
                    "total": output.timings.total_ms,
                }))
            } else {
                result
            };
            Ok(result)
        }
        ActiveEngineSelection::Parakeet { model_name } => {
            let input_path = input.path(source)?;
            let manager = app.state::<ParakeetManager>();
            let cancel = request.cancellation.as_arc();

            // The Nano Metal worker serves this take; Core ML loads only on a fallback.
            let pilot = manager.nano_metal_serves(app, model_name);
            // A keep-warm in flight holds the sidecar; wait it out before the load
            // so the take's log separates that reload from load and inference.
            let warm_wait_ms = manager.wait_for_warm_ms(Some(&*cancel)).await;
            let generation = take_generation(request);
            #[cfg(target_os = "macos")]
            if let Some(generation) = generation {
                telemetry::stage(generation, Stage::EngineWait, warm_wait_ms);
            }
            let load = async {
                #[cfg(all(target_os = "windows", target_arch = "x86_64"))]
                if ParakeetManager::uses_pilot_admission(app, model_name) {
                    return Ok(());
                }
                if pilot {
                    return Ok(());
                }
                let started = Instant::now();
                let result = manager
                    .load_model_with_cancel(app, model_name, Some(cancel.clone()))
                    .await;
                if let Some(generation) = generation {
                    telemetry::stage_since(generation, Stage::EngineLoad, started);
                }
                result
            };
            // The take this request belongs to, not whichever take is newest.
            let note_generation = (cfg!(target_os = "macos")
                && matches!(source, TranscriptionSource::DesktopRecording))
            .then(|| match request.queue_wait {
                QueueWait::Take(generation) => generation,
                _ => crate::commands::audio::current_recording_generation(),
            });
            let preparing = |generation| {
                crate::outcome::present(
                    app,
                    crate::outcome::Scope::take(generation),
                    crate::outcome::Outcome::Note(crate::outcome::Note::ParakeetPreparing),
                )
            };
            let loaded = if let Some(generation) = note_generation {
                tell_if_slow(load, PARAKEET_PREPARING_AFTER, || manager.is_loading_model(), || {
                    preparing(generation)
                })
                .await
            } else {
                load.await
            };
            if let Err(e) = loaded {
                if request.cancellation.is_cancelled() {
                    return Err(cancelled(source));
                }
                if let Some(generation) = generation {
                    use crate::parakeet::error::ParakeetError;
                    let reason = match &e {
                        ParakeetError::Terminated => FailureReason::SidecarDied,
                        ParakeetError::Timeout { .. } => FailureReason::EngineTimeout,
                        _ => FailureReason::EngineLoadFailed,
                    };
                    telemetry::failure(generation, reason);
                }
                return Err(from_local_engine_string(
                    &format!("Parakeet model load failed: {e}"),
                    source,
                ));
            }
            if request.cancellation.is_cancelled() {
                return Err(cancelled(source));
            }

            let mut options = parakeet_options(app, model_name, request, translate, Some(cancel));
            options.warm_wait_ms = warm_wait_ms;
            options.coreml_preloaded = !pilot;
            options.take_generation = generation;
            let transcribe = manager.transcribe_with_custom_vocabulary(
                app, model_name, input_path.to_path_buf(), options,
            );
            // A pilot fallback loads Core ML inside the take: the same note.
            let transcribed = match note_generation.filter(|_| pilot) {
                Some(generation) => {
                    tell_if_slow(
                        transcribe,
                        PARAKEET_PREPARING_AFTER,
                        || manager.is_loading_model(),
                        || preparing(generation),
                    )
                    .await
                }
                None => transcribe.await,
            };
            match transcribed {
                Ok(ParakeetResponse::Transcription {
                    text,
                    segments,
                    language,
                    duration,
                }) => {
                    let timings = manager.latest_timing_snapshot();
                    let result = parakeet_transcription(
                        job,
                        text,
                        segments,
                        language,
                        effective_parakeet_audio_duration_ms(duration, input_path),
                    );
                    let result = if matches!(source, TranscriptionSource::AudioFile) {
                        result.with_span_timings_ms(serde_json::json!({
                            "model_load": timings.model_load_ms,
                            "inference": timings.inference_ms,
                            "total": timings.total_ms,
                        }))
                    } else {
                        result
                    };
                    Ok(result)
                }
                Ok(ParakeetResponse::Error { code, message, .. }) => Err(TranscriptionError::new(
                    TranscriptionErrorCode::EngineFailed,
                    source,
                    "Transcription failed",
                )
                .with_detail(format!("Parakeet error {code}: {message}"))),
                Ok(_) => Err(TranscriptionError::new(
                    TranscriptionErrorCode::ResponseInvalid,
                    source,
                    "Transcription failed",
                )
                .with_detail("unexpected Parakeet response")),
                Err(e) => Err(from_local_engine_string(
                    &format!("Parakeet transcription failed: {e}"),
                    source,
                )),
            }
        }
        ActiveEngineSelection::Cloud { provider, model_name } => {
            let input_path = input.path(source)?;
            ensure_cloud_task_supported(*provider, translate, source)?;

            let key = match secure_get(app, provider.key_name()) {
                Ok(Some(key)) if !key.trim().is_empty() => key,
                _ => {
                    return Err(TranscriptionError::new(
                        TranscriptionErrorCode::Unauthorized,
                        source,
                        format!("{} API key not set", provider.display_name()),
                    ))
                }
            };
            if let QueueWait::Take(generation) = request.queue_wait {
                let origin = crate::recording::origin::Origin::for_take(generation);
                if !origin.allows_retry(Some(provider.id()), false) {
                    return Err(TranscriptionError::new(
                        TranscriptionErrorCode::EngineUnavailable,
                        source,
                        crate::recording::origin::REFUSED,
                    ));
                }
            }
            if matches!(request.queue_wait, QueueWait::Take(_) | QueueWait::FileDialog) {
                crate::commands::audio::route::check_file_cloud(app, Some(provider.id()), *provider)
                    .await
                    .map_err(|reason| {
                        TranscriptionError::new(TranscriptionErrorCode::EngineUnavailable, source, reason)
                    })?;
                if request.cancellation.is_cancelled() {
                    return Err(cancelled(source));
                }
            }
            let vocabulary = request.context.local_vocabulary.as_deref().cloned().unwrap_or_else(||
                crate::writing::vocabulary_scope::load(app, take_generation(request)).unwrap_or_default()
            );
            let attempt = execute_cloud_attempt(*provider, model_name,
                || provider.selected_model(app).id,
                |model| {
                    provider.transcribe_typed(
                        app,
                        &key,
                        model,
                        input_path,
                        language,
                        &request.spoken_languages,
                        &vocabulary,
                    )
                },
            );
            let sent = Instant::now();
            let outcome = if matches!(request.queue_wait, QueueWait::Take(_) | QueueWait::FileDialog) {
                crate::commands::audio::route::guard_submissions(
                    app,
                    *provider,
                    &request.cancellation,
                    attempt,
                )
                .await
            } else {
                attempt.await
            };
            if let Some(generation) = take_generation(request) {
                telemetry::stage_since(generation, Stage::Inference, sent);
            }
            if request.cancellation.is_cancelled() {
                return Err(cancelled(source));
            }
            match outcome {
                Ok(transcript) => Ok(cloud_transcription_result(job, transcript)),
                Err(e) => Err(from_stt_error(&e, source)),
            }
        }
        // Stage 5: sending to a peer goes through the multipart remote client.
        ActiveEngineSelection::Remote { .. } => Err(TranscriptionError::new(
            TranscriptionErrorCode::Internal,
            source,
            "Remote (send-to-peer) transcription via the executor is wired by the remote-client port (Stage 5).",
        )),
    }
}

/// The result a Parakeet transcription response becomes.
pub(crate) fn parakeet_transcription(
    job: &TranscriptionJob,
    text: String,
    segments: Vec<crate::parakeet::messages::ParakeetSegment>,
    language: Option<String>,
    audio_duration_ms: Option<u64>,
) -> TranscriptionResult {
    TranscriptionResult::new(job, text)
        .with_transcript_language(language)
        .with_segments(parakeet_segments_to_transcription_segments(segments))
        .with_audio_duration_ms(audio_duration_ms)
}

/// Returns the audio duration in milliseconds for a Parakeet transcription.
///
/// The Parakeet sidecar's `duration` field is often `0.0` (a known FluidAudio
/// bug). When `sidecar_secs` is `Some(s)` with `s > 0.0` we trust it; otherwise
/// we fall back to reading the WAV header of `input_path` directly.
pub(crate) fn effective_parakeet_audio_duration_ms(
    sidecar_secs: Option<f32>,
    input_path: &std::path::Path,
) -> Option<u64> {
    if let Some(s) = sidecar_secs {
        if s > 0.0 {
            return Some((s * 1000.0) as u64);
        }
    }
    crate::parakeet::messages::wav_duration_seconds(input_path)
        .map(|s| (s.max(0.0) * 1000.0) as u64)
}
