//! Stage 1 transcription executor.
//!
//! `transcribe_with_app` is the single entry point that resolves an
//! [`EngineSelection`] to a concrete engine and runs the job, returning the
//! existing [`TranscriptionResult`] shape or a typed [`TranscriptionError`].
//!
//! Stage 1 (plan 014) is additive: no existing callsite is rewired yet. The
//! executor fully handles `EngineSelection::Explicit` routing to the local and
//! cloud engines (Whisper / Parakeet / Cloud) by delegating to the existing
//! engine helpers. Two routes are intentionally deferred to later migration
//! stages and return a typed error if reached:
//! - `EngineSelection::HostDefault` (remote-server inbound) — Stage 4.
//! - `EngineSelection::Explicit { engine: Remote, .. }` (send-to-peer) — Stage 5 (multipart wire).
//!
//! `run_with_policy` enforces [`TimeoutPolicy`] at this seam (plan 015): an
//! interactive watchdog sets the shared cancellation flag on deadline (it never
//! aborts the blocking decode), Whisper retries, and cloud uses a network timeout.

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

use super::input::PreparedInput;
use tauri::{AppHandle, Manager};

pub(crate) const LOCAL_ENGINE_TIMEOUT_GRACE: Duration = Duration::from_secs(2);
/// A dictation queued for the engine longer than this says what it waits for.
const ENGINE_WAIT_CUE_AFTER: Duration = Duration::from_secs(1);

use crate::parakeet::manager::{ParakeetManager, ParakeetTranscriptionOptions};
use crate::parakeet::messages::ParakeetResponse;
use crate::provider_capabilities::ProviderEngine;
use crate::secure_store::secure_get;
use crate::transcription::engine_clock::{EngineClock, FileTranscriptionMark};
use crate::transcription::engine_priority::{self, EngineUse, ENGINE};
use crate::transcription::engines::{
    parakeet_segments_to_transcription_segments, resolve_engine_for_model,
    transcribe_whisper_with_acceleration, transcription_watchdog_budget, ActiveEngineSelection,
};
use crate::transcription::error::{
    from_local_engine_string, from_stt_error, TranscriptionError, TranscriptionErrorCode,
};
use crate::transcription::request::{
    CancellationToken, CleanupPolicy, EngineSelection, QueueWait, TimeoutPolicy,
    TranscriptionAudio, TranscriptionRequest,
};
use crate::transcription::upload_windows;
use crate::transcription::{
    TranscriptionJob, TranscriptionResult, TranscriptionSource, TranscriptionTask,
};

/// Resolve, route, and run one transcription request.
pub async fn transcribe_with_app(
    app: &AppHandle,
    request: TranscriptionRequest,
) -> Result<TranscriptionResult, TranscriptionError> {
    let source = request.source;

    let active = resolve_active(app, &request.engine, source).await?;
    let job = TranscriptionJob {
        source,
        engine: active.engine_name().to_string(),
        model: active.model_name().to_string(),
        spoken_language: request.spoken_language.clone(),
        task: request.task,
    };

    let outcome = Box::pin(run_with_policy(app, &request, &active, &job)).await;

    if let TranscriptionAudio::Path {
        path,
        cleanup: policy,
        ..
    } = &request.audio
    {
        let (success, retryable) = match &outcome {
            Ok(_) => (true, false),
            Err(e) => (false, e.retryable),
        };
        if should_delete_input(policy, success, retryable) {
            if let Err(e) = std::fs::remove_file(path) {
                log::warn!("executor: failed to remove input audio: {}", e.kind());
            }
        }
    }

    outcome
}

async fn resolve_active(
    app: &AppHandle,
    engine: &EngineSelection,
    source: TranscriptionSource,
) -> Result<ActiveEngineSelection, TranscriptionError> {
    if let Some(error) = deferred_executor_route_error(engine, source) {
        return Err(error);
    }

    match engine {
        EngineSelection::Explicit { engine, model } => {
            resolve_engine_for_model(app, model, Some(engine.as_str()))
                .await
                .map_err(|e| from_local_engine_string(&e, source))
        }
        EngineSelection::HostDefault => unreachable!("deferred route checked before resolution"),
    }
}

fn deferred_executor_route_error(
    engine: &EngineSelection,
    source: TranscriptionSource,
) -> Option<TranscriptionError> {
    match engine {
        EngineSelection::Explicit {
            engine: ProviderEngine::Remote,
            ..
        } => Some(TranscriptionError::new(
            TranscriptionErrorCode::Internal,
            source,
            "Remote engine selection is handled outside the transcription executor by the desktop remote transcription path.",
        )),
        // Stage 4: remote-server inbound snapshots its own shared engine/model.
        EngineSelection::HostDefault => Some(TranscriptionError::new(
            TranscriptionErrorCode::Internal,
            source,
            "Host-default engine resolution is wired by the remote-server inbound port (Stage 4).",
        )),
        _ => None,
    }
}

/// Reject a translate-to-English task a cloud engine cannot honor.
///
/// Every curated cloud provider transcribes in the spoken language
/// (`supports_translate_task == false`). Routing such a request through would
/// return source-language text that `TranscriptionResult::new` then mislabels
/// as English — it falls back to `"en"` for a translate task. Reject up front
/// so the caller never receives mislabeled output. An engine that genuinely
/// supports the task passes through unchanged (none of the cloud engines do
/// today).
pub(crate) fn ensure_cloud_task_supported(
    provider: crate::cloud_stt::CloudProvider,
    translate: bool,
    source: TranscriptionSource,
) -> Result<(), TranscriptionError> {
    if translate
        && !ProviderEngine::from_engine_str(provider.id())
            .map(|engine| engine.capabilities().supports_translate_task)
            .unwrap_or(false)
    {
        return Err(TranscriptionError::new(
            TranscriptionErrorCode::EngineUnavailable,
            source,
            format!(
                "{} cannot translate to English. Choose a local engine that can, such as Whisper.",
                provider.display_name()
            ),
        ));
    }
    Ok(())
}

/// The take this request belongs to, when it is a desktop dictation.
fn take_generation(request: &TranscriptionRequest) -> Option<u64> {
    match request.queue_wait {
        QueueWait::Take(generation) => Some(generation),
        QueueWait::Counted | QueueWait::FileDialog => None,
    }
}

async fn route_once(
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

async fn route_engine(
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
                |model| provider.transcribe_typed(app, &key, model, input_path, language, &vocabulary),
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

/// Keep model resolution and provider dispatch at one testable boundary.
pub(crate) fn execute_cloud_attempt<T>(
    provider: crate::cloud_stt::CloudProvider,
    requested: &str,
    selected: impl FnOnce() -> &'static str,
    execute: impl FnOnce(&'static str) -> T,
) -> T {
    execute(provider.execution_model_id(requested, selected))
}

fn cloud_transcription_result(
    job: &TranscriptionJob,
    transcript: crate::cloud_stt::CloudTranscript,
) -> TranscriptionResult {
    let mut result = TranscriptionResult::new(job, transcript.text);
    result.whisper_style_hint_sent = transcript.whisper_style_hint_sent;
    result
}

/// Run one engine attempt under the request's [`TimeoutPolicy`], carrying the
/// desktop hot-path behaviors plan 015 enforces: a single normalization for local
/// engines, an interactive watchdog that sets the shared cancellation flag on
/// deadline (NEVER aborting the blocking decode), Whisper retry, and a network
/// timeout for cloud.
async fn run_with_policy(
    app: &AppHandle,
    request: &TranscriptionRequest,
    active: &ActiveEngineSelection,
    job: &TranscriptionJob,
) -> Result<TranscriptionResult, TranscriptionError> {
    let source = request.source;

    #[cfg(all(target_os = "macos", target_arch = "aarch64"))]
    if let Some(result) = crate::whisper::eager_final::finish(app, request, active, job).await {
        return Ok(result);
    }

    let prepared =
        PreparedInput::prepare(&request.audio, active, request.queue_wait, source).await?;
    let input = &prepared;
    let budget = match input {
        PreparedInput::Pcm { samples, .. } => watchdog_budget(&request.timeout, || {
            Some((samples.len() as u64).div_ceil(16))
        }),
        _ => watchdog_budget_for(input.path(source)?, &request.timeout),
    }
    .map(|budget| budget + preparation_allowance(active, &request.timeout));

    match active {
        // Cloud is network IO: an async timeout that drops the in-flight future is
        // safe and is the only way to bound a request the provider will not cancel.
        ActiveEngineSelection::Cloud { .. } => match budget {
            Some(deadline) => {
                match tokio::time::timeout(deadline, route_once(app, active, job, input, request))
                    .await
                {
                    Ok(result) => result,
                    Err(_) => Err(timed_out_error(source)),
                }
            }
            None => route_once(app, active, job, input, request).await,
        },
        // Local engines run a BLOCKING decode: a sibling watchdog flips the shared
        // cancel flag on deadline; the engine observes it and aborts cooperatively.
        // (Remote via the executor is deferred to Stage 5 and returns immediately.)
        _ => {
            // The budget counts engine time only: waiting in the queue for an
            // engine another job holds pauses the clock (see `engine_clock`).
            let clock = match request.queue_wait {
                QueueWait::Counted => EngineClock::counting_queue_time(),
                QueueWait::Take(_) | QueueWait::FileDialog => EngineClock::new(),
            };
            let _file_mark =
                matches!(source, TranscriptionSource::AudioFile).then(FileTranscriptionMark::enter);
            let _wait_cue = match request.queue_wait {
                QueueWait::Take(generation) => Some(AbortOnDrop(spawn_engine_wait_cue(
                    app,
                    clock.clone(),
                    generation,
                ))),
                QueueWait::Counted | QueueWait::FileDialog => None,
            };
            let timed_out = Arc::new(AtomicBool::new(false));
            let watchdog = budget.map(|deadline| {
                AbortOnDrop(spawn_cancel_watchdog(
                    app,
                    request.cancellation.clone(),
                    deadline,
                    timed_out.clone(),
                    clock.clone(),
                ))
            });

            // Run the local engine. The helper returns the RAW result for any
            // decode that completed within the hard deadline — it never consults
            // the watchdog flag on that path — so we deliberately do NOT remap
            // here. Reading `timed_out` while the watchdog is still live races a
            // decode that completed near the cooperative deadline (the watchdog
            // could set the flag in the gap between engine completion and the
            // read) and would convert a genuine success into a Timeout.
            let result = if matches!(active, ActiveEngineSelection::Whisper { .. }) {
                run_local_engine_with_hard_timeout(
                    clock.scope(route_local(app, active, job, input, request)),
                    budget,
                    LOCAL_ENGINE_TIMEOUT_GRACE,
                    request.cancellation.clone(),
                    timed_out.clone(),
                    source,
                    &clock,
                )
                .await
            } else {
                clock
                    .scope(route_local(app, active, job, input, request))
                    .await
            };

            // Abort the cooperative watchdog BEFORE consulting `timed_out`. Once
            // aborted it can no longer set the flag, closing the completion-window
            // race for a decode that beat the cooperative deadline.
            drop(watchdog);

            // The helper's hard-timeout branch already returned a Timeout; don't
            // rebuild it. Remap only non-timeout results when the watchdog fired
            // — its firing makes every outcome untrusted (cancellation requested,
            // and on Windows the GPU sidecar may have been aborted mid-decode).
            if matches!(
                &result,
                Err(error) if error.code == TranscriptionErrorCode::Timeout
            ) {
                return result;
            }

            remap_timed_out(result, timed_out.load(Ordering::SeqCst), source)
        }
    }
}

/// Duration of a WAV file in milliseconds, or `None` if it cannot be read.
fn wav_duration_ms(path: &Path) -> Option<u64> {
    let reader = hound::WavReader::open(path).ok()?;
    let spec = reader.spec();
    if spec.sample_rate == 0 || spec.channels == 0 {
        return None;
    }
    let frames = (reader.duration() / spec.channels as u32) as u64;
    Some(
        frames
            .saturating_mul(1000)
            .saturating_add(spec.sample_rate as u64 - 1)
            / spec.sample_rate as u64,
    )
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

/// A warm Parakeet load takes about half a second. A load still running after this
/// is the one-time Neural Engine compile macOS redoes after an update (80-106 s).
const PARAKEET_PREPARING_AFTER: Duration = Duration::from_secs(2);

/// Runs `work` to the end. Once it has run for `after`, checks `is_slow` every second
/// and calls `on_slow` the first time it holds.
async fn tell_if_slow<T>(
    work: impl std::future::Future<Output = T>,
    after: Duration,
    is_slow: impl Fn() -> bool,
    on_slow: impl FnOnce(),
) -> T {
    tokio::pin!(work);
    let mut check =
        tokio::time::interval_at(tokio::time::Instant::now() + after, Duration::from_secs(1));
    check.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
    loop {
        tokio::select! {
            biased;
            output = &mut work => return output,
            _ = check.tick() => if is_slow() { break; },
        }
    }
    on_slow();
    work.await
}

/// A cold Parakeet load (the Neural Engine compile) may run inside a dictation's
/// budget, so the watchdog leaves room for one full load on top of the decode.
fn preparation_allowance(active: &ActiveEngineSelection, policy: &TimeoutPolicy) -> Duration {
    if cfg!(target_os = "macos")
        && matches!(policy, TimeoutPolicy::Interactive)
        && matches!(active, ActiveEngineSelection::Parakeet { .. })
    {
        Duration::from_secs(crate::parakeet::messages::LOAD_MODEL_TIMEOUT_SECS)
    } else {
        Duration::ZERO
    }
}

/// Aborts the watchdog when the attempt ends, including when its task is aborted.
struct AbortOnDrop(tokio::task::JoinHandle<()>);

impl Drop for AbortOnDrop {
    fn drop(&mut self) {
        self.0.abort();
    }
}

/// The watchdog/timeout budget for an attempt, or `None` to run unbounded.
pub(crate) fn watchdog_budget_for(attempt_path: &Path, policy: &TimeoutPolicy) -> Option<Duration> {
    watchdog_budget(policy, || wav_duration_ms(attempt_path))
}

fn watchdog_budget(
    policy: &TimeoutPolicy,
    duration_ms: impl FnOnce() -> Option<u64>,
) -> Option<Duration> {
    match policy {
        TimeoutPolicy::None => None,
        TimeoutPolicy::Explicit(deadline) => Some(*deadline),
        TimeoutPolicy::Interactive | TimeoutPolicy::Upload => {
            Some(transcription_watchdog_budget(duration_ms()))
        }
    }
}

/// The plan 015 interactive watchdog: on deadline, set `timed_out` and the shared
/// cancellation flag (the blocking engines observe it and abort), and on Windows
/// abort the GPU sidecar. The caller aborts the returned handle if the engine
/// finishes first.
fn spawn_cancel_watchdog(
    app: &AppHandle,
    cancellation: CancellationToken,
    budget: Duration,
    timed_out: Arc<AtomicBool>,
    clock: EngineClock,
) -> tokio::task::JoinHandle<()> {
    #[cfg(target_os = "windows")]
    let app = app.clone();
    #[cfg(not(target_os = "windows"))]
    let _ = app;
    tokio::spawn(async move {
        clock.elapse(budget).await;
        timed_out.store(true, Ordering::SeqCst);
        cancellation.time_out();
        log::warn!(
            "Transcription watchdog timed out after {} seconds",
            budget.as_secs()
        );
        #[cfg(target_os = "windows")]
        {
            app.state::<crate::whisper::gpu_sidecar::GpuSidecarClient>()
                .abort_request(&cancellation.as_arc());
        }
    })
}

/// Tells the pill, for this take, what the dictation is queued behind once it
/// has waited for the engine past [`ENGINE_WAIT_CUE_AFTER`], and clears it when
/// the dictation gets the engine.
fn spawn_engine_wait_cue(
    app: &AppHandle,
    clock: EngineClock,
    generation: u64,
) -> tokio::task::JoinHandle<()> {
    let app = app.clone();
    tokio::spawn(crate::transcription::engine_clock::report_waits(
        clock,
        ENGINE_WAIT_CUE_AFTER,
        crate::transcription::engine_clock::engine_holder,
        move |waiting_for| {
            if waiting_for.is_some() {
                log::info!("Dictation is queued behind another engine job");
            }
            let _ = crate::state::app_state::emit_to_window(
                &app,
                "pill",
                "transcription-wait",
                serde_json::json!({ "generation": generation, "waiting_for": waiting_for }),
            );
        },
    ))
}

async fn run_local_engine_with_hard_timeout<Fut>(
    run: Fut,
    budget: Option<Duration>,
    grace: Duration,
    cancellation: CancellationToken,
    timed_out: Arc<AtomicBool>,
    source: TranscriptionSource,
    clock: &EngineClock,
) -> Result<TranscriptionResult, TranscriptionError>
where
    Fut: std::future::Future<Output = Result<TranscriptionResult, TranscriptionError>>,
{
    let Some(deadline) = budget else {
        // No hard bound: run to completion. The cooperative watchdog (if any) is
        // consulted by the caller AFTER it aborts the watchdog, so return the raw
        // result here rather than remapping against a still-live flag.
        return run.await;
    };

    let hard_deadline = deadline.saturating_add(grace);
    tokio::pin!(run);
    tokio::select! {
        biased;
        // The engine completed within the hard deadline. Return the raw result;
        // the caller remaps against the (by-then aborted) watchdog flag. Reading
        // `timed_out` here would race the still-live cooperative watchdog and
        // could convert a genuine success that landed near the cooperative
        // deadline into a Timeout.
        result = &mut run => result,
        () = clock.elapse(hard_deadline) => {
            timed_out.store(true, Ordering::SeqCst);
            cancellation.time_out();
            log::warn!(
                "Transcription hard timeout elapsed after {} seconds",
                hard_deadline.as_secs()
            );
            Err(timed_out_error(source))
        }
    }
}

/// Runs a local engine with its priority lock held: one turn for a dictation
/// or any other single run, one turn per window for an upload from the
/// Transcribe-a-file dialog, so a dictation can go between windows.
async fn route_local(
    app: &AppHandle,
    active: &ActiveEngineSelection,
    job: &TranscriptionJob,
    input: &PreparedInput<'_>,
    request: &TranscriptionRequest,
) -> Result<TranscriptionResult, TranscriptionError> {
    let single = |kind| async move {
        local_turn(app, active, job, input, request, kind)
            .await
            .map(|(result, _)| result)
    };
    if request.queue_wait != QueueWait::FileDialog {
        return single(EngineUse::Dictation).await;
    }
    let opened = {
        let path = input.path(request.source)?.to_path_buf();
        tokio::task::spawn_blocking(move || upload_windows::Windows::open(&path)).await
    };
    let windows = match opened {
        Ok(Ok(Some(windows))) => windows,
        Ok(Ok(None)) => return single(EngineUse::UploadWindow).await,
        Ok(Err(_)) | Err(_) => {
            log::warn!("upload_window: could not cut the file into windows; decoding it whole");
            return single(EngineUse::UploadWindow).await;
        }
    };
    let whisper = matches!(active, ActiveEngineSelection::Whisper { .. });
    decode_windows(
        windows,
        job,
        &request.cancellation,
        request.source,
        |path, previous| {
            let mut window_request = request.clone();
            if whisper {
                window_request.initial_prompt =
                    upload_windows::window_prompt(request.initial_prompt.as_deref(), &previous);
            }
            async move {
                local_turn(
                    app,
                    active,
                    job,
                    &PreparedInput::File(path),
                    &window_request,
                    EngineUse::UploadWindow,
                )
                .await
            }
        },
    )
    .await
}

/// Cuts the upload's windows one at a time and decodes each with `decode`
/// (given the window's audio and the previous window's text), then joins the
/// windows' results in order.
async fn decode_windows<F, Fut>(
    mut windows: upload_windows::Windows,
    job: &TranscriptionJob,
    cancellation: &CancellationToken,
    source: TranscriptionSource,
    mut decode: F,
) -> Result<TranscriptionResult, TranscriptionError>
where
    F: FnMut(PathBuf, String) -> Fut,
    Fut: std::future::Future<Output = Result<(TranscriptionResult, Duration), TranscriptionError>>,
{
    let started = Instant::now();
    let mut parts = Vec::new();
    let mut previous_text = String::new();
    loop {
        if cancellation.is_cancelled() {
            return Err(cancelled(source));
        }
        let cancel = cancellation.as_arc();
        let (rest, next) = tokio::task::spawn_blocking(move || {
            let next = windows.next_window(&cancel);
            (windows, next)
        })
        .await
        .map_err(|_| window_error(source))?;
        windows = rest;
        let window = match next {
            Ok(Some(window)) => window,
            Ok(None) if cancellation.is_cancelled() => return Err(cancelled(source)),
            Ok(None) => break,
            Err(_) => return Err(window_error(source)),
        };
        let (result, engine_time) =
            decode(window.audio.path().to_path_buf(), previous_text.clone()).await?;
        log::info!(
            "upload_window: decoded idx={} audio_s={:.1} engine_ms={}",
            parts.len(),
            window.audio_ms as f64 / 1000.0,
            engine_time.as_millis()
        );
        previous_text.clone_from(&result.raw_text);
        parts.push((window.start_ms, result));
    }
    log::info!(
        "upload_window: done windows={} total_ms={}",
        parts.len(),
        started.elapsed().as_millis()
    );
    Ok(upload_windows::join(job, parts))
}

/// One local engine run in a turn of the priority lock; also returns the time
/// it held the engine. A blocking worker the run starts keeps the turn until it
/// exits, even past a hard timeout.
async fn local_turn(
    app: &AppHandle,
    active: &ActiveEngineSelection,
    job: &TranscriptionJob,
    input: &PreparedInput<'_>,
    request: &TranscriptionRequest,
    kind: EngineUse,
) -> Result<(TranscriptionResult, Duration), TranscriptionError> {
    let paused = kind == EngineUse::UploadWindow && ENGINE.dictation_pending();
    if paused {
        tell_file_dialog_paused(app, true);
    }
    let cancellation = request.cancellation.clone();
    let turn = ENGINE
        .acquire(kind, move || cancellation.is_cancelled())
        .await;
    if paused {
        tell_file_dialog_paused(app, false);
    }
    let Some(turn) = turn else {
        return Err(cancelled(request.source));
    };
    crate::utils::stop_stages::mark(crate::utils::stop_stages::Mark::EngineAdmitted);
    let started = Instant::now();
    let run = async {
        if matches!(active, ActiveEngineSelection::Whisper { .. }) {
            run_whisper_with_retry(app, active, job, input, request).await
        } else {
            route_once(app, active, job, input, request).await
        }
    };
    let result = engine_priority::holding(turn, run).await;
    result.map(|result| (result, started.elapsed()))
}

fn window_error(source: TranscriptionSource) -> TranscriptionError {
    TranscriptionError::new(
        TranscriptionErrorCode::Internal,
        source,
        "Failed to read the audio file for transcription",
    )
    .with_detail("upload window could not be cut")
}

/// Tells the Transcribe-a-file dialog its upload waits for a dictation.
fn tell_file_dialog_paused(app: &AppHandle, paused: bool) {
    if paused {
        log::info!("upload_window: paused for a dictation");
    }
    let _ = crate::state::app_state::emit_to_window(
        app,
        "main",
        "file-transcription-paused",
        serde_json::json!({ "paused": paused }),
    );
}

/// Whisper desktop parity: retry the engine up to 3 times (500 ms apart),
/// breaking immediately on cancellation. Normalization is NOT repeated — the
/// attempt path is prepared once by the caller.
async fn run_whisper_with_retry(
    app: &AppHandle,
    active: &ActiveEngineSelection,
    job: &TranscriptionJob,
    input: &PreparedInput<'_>,
    request: &TranscriptionRequest,
) -> Result<TranscriptionResult, TranscriptionError> {
    const MAX_RETRIES: u32 = 3;
    const RETRY_DELAY_MS: u64 = 500;
    let source = request.source;

    let mut result = route_once(app, active, job, input, request).await;
    let mut attempt = 1;
    let mut fallback = None;
    while attempt < MAX_RETRIES {
        match &result {
            Ok(_) => break,
            Err(error) if error.code == TranscriptionErrorCode::Cancelled => break,
            Err(_) => {
                tokio::time::sleep(Duration::from_millis(RETRY_DELAY_MS)).await;
                if request.cancellation.is_cancelled() {
                    return Err(cancelled(source));
                }
                attempt += 1;
                if attempt == 2 {
                    fallback = input.file_fallback(source)?;
                }
                result = route_once(
                    app,
                    active,
                    job,
                    fallback.as_ref().unwrap_or(input),
                    request,
                )
                .await;
            }
        }
    }
    result
}

/// When the watchdog fired, every outcome is untrusted: cancellation has been
/// requested and the Windows GPU sidecar may have been aborted. Surface timeout.
fn remap_timed_out(
    result: Result<TranscriptionResult, TranscriptionError>,
    timed_out: bool,
    source: TranscriptionSource,
) -> Result<TranscriptionResult, TranscriptionError> {
    if timed_out {
        Err(timed_out_error(source))
    } else {
        result
    }
}

fn timed_out_error(source: TranscriptionSource) -> TranscriptionError {
    TranscriptionError::new(
        TranscriptionErrorCode::Timeout,
        source,
        "Transcription timed out",
    )
}

fn cancelled(source: TranscriptionSource) -> TranscriptionError {
    TranscriptionError::new(
        TranscriptionErrorCode::Cancelled,
        source,
        "Transcription cancelled",
    )
}

/// Whether a caller-provided input file should be removed after the attempt.
fn should_delete_input(policy: &CleanupPolicy, success: bool, retryable: bool) -> bool {
    match policy {
        CleanupPolicy::CallerOwns => false,
        CleanupPolicy::DeleteAfterAttempt => true,
        CleanupPolicy::PreserveOnRetryableFailure => success || !retryable,
    }
}

#[cfg(test)]
mod tests {
    use super::decode_windows;

    fn future_size<F: std::future::Future>(_never_called: impl FnOnce() -> F) -> usize {
        std::mem::size_of::<F>()
    }

    #[allow(unreachable_code, unused_variables)]
    #[test]
    fn routing_a_take_adds_almost_nothing_to_the_engine_future() {
        let route = future_size(|| {
            super::route_once(
                unreachable!(),
                unreachable!(),
                unreachable!(),
                unreachable!(),
                unreachable!(),
            )
        });
        let engine = future_size(|| {
            super::route_engine(
                unreachable!(),
                unreachable!(),
                unreachable!(),
                unreachable!(),
                unreachable!(),
            )
        });
        // Every transcription command future nests this one several times.
        assert!(
            route <= engine + 256,
            "route_once {route} bytes, route_engine {engine}"
        );
    }
    use super::should_delete_input;
    use super::{
        cancelled, deferred_executor_route_error, effective_parakeet_audio_duration_ms,
        ensure_cloud_task_supported, remap_timed_out, run_local_engine_with_hard_timeout,
        tell_if_slow, watchdog_budget_for, wav_duration_ms, EngineClock,
        LOCAL_ENGINE_TIMEOUT_GRACE, PARAKEET_PREPARING_AFTER,
    };
    use crate::provider_capabilities::ProviderEngine;
    use crate::transcription::error::{TranscriptionError, TranscriptionErrorCode};
    use crate::transcription::input::is_normalized_wav;
    use crate::transcription::request::{
        CancellationToken, CleanupPolicy, EngineSelection, TimeoutPolicy,
    };
    use crate::transcription::{
        TranscriptionJob, TranscriptionResult, TranscriptionSource, TranscriptionTask,
    };
    use hound::{SampleFormat, WavSpec, WavWriter};
    use std::path::Path;
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::sync::Arc;
    use std::time::Duration;
    use tempfile::NamedTempFile;

    const CASES: [(bool, bool); 3] = [(true, false), (false, true), (false, false)];

    #[test]
    fn caller_owns_never_deletes() {
        for (success, retryable) in CASES {
            assert!(!should_delete_input(
                &CleanupPolicy::CallerOwns,
                success,
                retryable
            ));
        }
    }

    #[test]
    fn delete_after_attempt_always_deletes() {
        for (success, retryable) in CASES {
            assert!(should_delete_input(
                &CleanupPolicy::DeleteAfterAttempt,
                success,
                retryable
            ));
        }
    }

    #[test]
    fn preserve_on_retryable_keeps_only_retryable_failures() {
        // success -> delete
        assert!(should_delete_input(
            &CleanupPolicy::PreserveOnRetryableFailure,
            true,
            false
        ));
        // non-retryable failure -> delete
        assert!(should_delete_input(
            &CleanupPolicy::PreserveOnRetryableFailure,
            false,
            false
        ));
        // retryable failure -> keep for retry
        assert!(!should_delete_input(
            &CleanupPolicy::PreserveOnRetryableFailure,
            false,
            true
        ));
    }

    fn sample_job() -> TranscriptionJob {
        TranscriptionJob {
            source: TranscriptionSource::DesktopRecording,
            engine: "whisper".to_string(),
            model: "base".to_string(),
            spoken_language: None,
            task: TranscriptionTask::Transcribe,
        }
    }

    #[test]
    fn beta5_4c_cloud_hint_provenance_reaches_sanitizer_for_every_source() {
        use crate::cloud_stt::CloudTranscript;
        use crate::writing::{sanitize_transcript, WHISPER_STYLE_HINT};
        let text = format!("{WHISPER_STYLE_HINT} Send it now.");
        for source in [
            TranscriptionSource::DesktopRecording,
            TranscriptionSource::AudioFile,
            TranscriptionSource::AudioBytes,
            TranscriptionSource::RemoteServer,
        ] {
            for (engine, hint_sent) in [
                ("openai", true),
                ("groq", true),
                ("openai", false),
                ("groq", false),
                ("deepgram", false),
                ("soniox", false),
                ("cohere", false),
                ("gemini", false),
                ("muse", false),
            ] {
                let job = TranscriptionJob {
                    source,
                    engine: engine.to_string(),
                    ..sample_job()
                };
                let mut transcript = CloudTranscript::from(text.clone());
                transcript.whisper_style_hint_sent = hint_sent;
                let result = super::cloud_transcription_result(&job, transcript);
                assert_eq!(result.whisper_style_hint_sent, hint_sent);
                assert_eq!(
                    sanitize_transcript(&result.raw_text, result.whisper_style_hint_sent),
                    if hint_sent { "Send it now." } else { &text },
                    "engine: {engine}, source: {source:?}"
                );
            }
        }
    }

    fn write_wav(path: &Path, sample_rate: u32, channels: u16, secs: f32) {
        let spec = WavSpec {
            channels,
            sample_rate,
            bits_per_sample: 16,
            sample_format: SampleFormat::Int,
        };
        let mut writer = WavWriter::create(path, spec).unwrap();
        let frames = (secs * sample_rate as f32) as usize;
        for _ in 0..frames {
            for _ in 0..channels {
                writer.write_sample(0i16).unwrap();
            }
        }
        writer.finalize().unwrap();
    }

    #[tokio::test]
    async fn local_hard_timeout_returns_timeout_and_cancels_without_waiting_for_engine() {
        let cancellation = CancellationToken::new();
        let timed_out = Arc::new(AtomicBool::new(false));
        let started = Arc::new(AtomicBool::new(false));
        let started_in_engine = started.clone();

        let result = run_local_engine_with_hard_timeout(
            async move {
                started_in_engine.store(true, Ordering::SeqCst);
                tokio::time::sleep(Duration::from_millis(200)).await;
                Ok(TranscriptionResult::new(&sample_job(), "late"))
            },
            Some(Duration::from_millis(5)),
            Duration::from_millis(5),
            cancellation.clone(),
            timed_out.clone(),
            TranscriptionSource::DesktopRecording,
            &EngineClock::new(),
        )
        .await;

        assert!(started.load(Ordering::SeqCst));
        assert!(cancellation.is_cancelled());
        assert_eq!(
            cancellation.cause(),
            Some(crate::transcription::request::CancelCause::EngineTimeout)
        );
        assert!(timed_out.load(Ordering::SeqCst));
        assert_eq!(result.unwrap_err().code, TranscriptionErrorCode::Timeout);
    }

    #[tokio::test(start_paused = true)]
    async fn a_take_queued_behind_a_file_job_times_out_on_its_decode_not_its_wait() {
        let gate = Arc::new(tokio::sync::Mutex::new(()));
        let file_job = gate.clone().lock_owned().await;
        let cancellation = CancellationToken::new();
        let timed_out = Arc::new(AtomicBool::new(false));
        let clock = EngineClock::new();
        let decode_started = Arc::new(AtomicBool::new(false));
        let take = tokio::spawn({
            let (gate, cancellation, timed_out, clock, decode_started) = (
                gate.clone(),
                cancellation.clone(),
                timed_out.clone(),
                clock.clone(),
                decode_started.clone(),
            );
            async move {
                let should_cancel = {
                    let cancellation = cancellation.clone();
                    move || cancellation.is_cancelled()
                };
                let decode = clock.scope(async move {
                    let _engine =
                        crate::transcription::engines::lock_local_model_gate(&gate, should_cancel)
                            .await
                            .map_err(|_| cancelled(TranscriptionSource::DesktopRecording))?;
                    decode_started.store(true, Ordering::SeqCst);
                    std::future::pending::<Result<TranscriptionResult, TranscriptionError>>().await
                });
                run_local_engine_with_hard_timeout(
                    decode,
                    Some(Duration::from_secs(180)),
                    LOCAL_ENGINE_TIMEOUT_GRACE,
                    cancellation,
                    timed_out,
                    TranscriptionSource::DesktopRecording,
                    &clock,
                )
                .await
            }
        });

        tokio::time::sleep(Duration::from_secs(300)).await;
        assert!(
            !take.is_finished(),
            "the wait for the engine must not time out"
        );
        assert!(!cancellation.is_cancelled());
        assert!(!decode_started.load(Ordering::SeqCst));

        drop(file_job);
        tokio::time::sleep(Duration::from_secs(181)).await;
        assert!(decode_started.load(Ordering::SeqCst));
        assert!(!take.is_finished(), "the decode gets its whole budget");

        tokio::time::sleep(Duration::from_secs(2)).await;
        let result = take.await.unwrap();
        assert_eq!(result.unwrap_err().code, TranscriptionErrorCode::Timeout);
        assert_eq!(
            cancellation.cause(),
            Some(crate::transcription::request::CancelCause::EngineTimeout)
        );
        assert!(timed_out.load(Ordering::SeqCst));
    }

    #[tokio::test]
    async fn local_engine_success_within_grace_is_not_remapped_to_timeout() {
        // The cooperative watchdog has fired right around the decode's completion
        // — exactly the completion window the old in-helper Ok-path remap read
        // inside of. Simulate that by pre-setting the shared flag.
        let cancellation = CancellationToken::new();
        let timed_out = Arc::new(AtomicBool::new(true));

        // The decode completes successfully well within the hard deadline
        // (budget + grace), i.e. inside the grace window around the cooperative
        // deadline.
        let result = run_local_engine_with_hard_timeout(
            async { Ok(TranscriptionResult::new(&sample_job(), "decoded")) },
            Some(Duration::from_millis(50)),
            Duration::from_secs(2),
            cancellation.clone(),
            timed_out.clone(),
            TranscriptionSource::DesktopRecording,
            &EngineClock::new(),
        )
        .await;

        // A genuine successful decode must be returned as-is — the helper no
        // longer consults the watchdog flag for a completed result; the caller
        // remaps only after aborting the watchdog.
        let ok = result.expect("successful decode must not be remapped to Timeout");
        assert_eq!(ok.raw_text, "decoded");
        // The helper must not cancel on the Ok path — only its own hard-timeout
        // branch cancels.
        assert!(
            !cancellation.is_cancelled(),
            "helper must not cancel on a completed result"
        );
    }

    #[test]
    fn remap_timed_out_relabels_cancelled_as_timeout_only_when_fired() {
        let err = || {
            Err::<TranscriptionResult, _>(TranscriptionError::new(
                TranscriptionErrorCode::Cancelled,
                TranscriptionSource::DesktopRecording,
                "Transcription cancelled",
            ))
        };

        // Watchdog fired: a cancellation is really a timeout.
        let remapped = remap_timed_out(err(), true, TranscriptionSource::DesktopRecording);
        assert_eq!(remapped.unwrap_err().code, TranscriptionErrorCode::Timeout);

        // No watchdog: a real user cancellation stays cancelled.
        let kept = remap_timed_out(err(), false, TranscriptionSource::DesktopRecording);
        assert_eq!(kept.unwrap_err().code, TranscriptionErrorCode::Cancelled);
    }

    #[test]
    fn remap_timed_out_maps_every_result_to_timeout_when_fired() {
        let cases = [
            Ok(TranscriptionResult::new(&sample_job(), "hi")),
            Err(TranscriptionError::new(
                TranscriptionErrorCode::Cancelled,
                TranscriptionSource::DesktopRecording,
                "Transcription cancelled",
            )),
            Err(TranscriptionError::new(
                TranscriptionErrorCode::EngineFailed,
                TranscriptionSource::DesktopRecording,
                "boom",
            )),
        ];

        for result in cases {
            let remapped = remap_timed_out(result, true, TranscriptionSource::DesktopRecording);
            assert_eq!(remapped.unwrap_err().code, TranscriptionErrorCode::Timeout);
        }

        let kept_ok = remap_timed_out(
            Ok(TranscriptionResult::new(&sample_job(), "hi")),
            false,
            TranscriptionSource::DesktopRecording,
        )
        .unwrap();
        assert_eq!(kept_ok.raw_text, "hi");

        for code in [
            TranscriptionErrorCode::Cancelled,
            TranscriptionErrorCode::EngineFailed,
        ] {
            let kept = remap_timed_out(
                Err(TranscriptionError::new(
                    code,
                    TranscriptionSource::DesktopRecording,
                    "original",
                )),
                false,
                TranscriptionSource::DesktopRecording,
            );
            assert_eq!(kept.unwrap_err().code, code);
        }
    }

    #[test]
    fn explicit_remote_selection_returns_clear_executor_error() {
        let error = deferred_executor_route_error(
            &EngineSelection::Explicit {
                engine: ProviderEngine::Remote,
                model: "remote_peer".to_string(),
            },
            TranscriptionSource::DesktopRecording,
        )
        .expect("remote selection should be rejected before executor resolution");

        assert_eq!(error.code, TranscriptionErrorCode::Internal);
        assert_eq!(error.source, TranscriptionSource::DesktopRecording);
        assert!(error
            .user_message
            .contains("outside the transcription executor"));
        assert!(error
            .user_message
            .contains("desktop remote transcription path"));
    }

    #[test]
    fn is_normalized_wav_accepts_only_16k_mono_s16() {
        let conforming = NamedTempFile::new().unwrap();
        write_wav(conforming.path(), 16_000, 1, 0.1);
        assert!(is_normalized_wav(conforming.path()));

        let wrong_rate = NamedTempFile::new().unwrap();
        write_wav(wrong_rate.path(), 44_100, 1, 0.1);
        assert!(!is_normalized_wav(wrong_rate.path()));

        let stereo = NamedTempFile::new().unwrap();
        write_wav(stereo.path(), 16_000, 2, 0.1);
        assert!(!is_normalized_wav(stereo.path()));

        assert!(!is_normalized_wav(Path::new("/nonexistent/file.wav")));
    }

    #[test]
    fn wav_duration_ms_reads_clip_length() {
        let tmp = NamedTempFile::new().unwrap();
        write_wav(tmp.path(), 16_000, 1, 1.0);
        let ms = wav_duration_ms(tmp.path()).expect("duration");
        assert!((990..=1010).contains(&ms), "expected ~1000ms, got {ms}");
        assert!(wav_duration_ms(Path::new("/nonexistent/file.wav")).is_none());
    }

    #[test]
    fn watchdog_budget_for_honors_policy() {
        let tmp = NamedTempFile::new().unwrap();
        write_wav(tmp.path(), 16_000, 1, 1.0);

        assert!(watchdog_budget_for(tmp.path(), &TimeoutPolicy::None).is_none());
        assert_eq!(
            watchdog_budget_for(
                tmp.path(),
                &TimeoutPolicy::Explicit(Duration::from_secs(42))
            ),
            Some(Duration::from_secs(42))
        );
        let budget = watchdog_budget_for(tmp.path(), &TimeoutPolicy::Interactive).unwrap();
        assert!(budget >= Duration::from_secs(180));
    }

    #[test]
    fn effective_parakeet_audio_duration_ms_fallback_cases() {
        // Write a 1-second 16 kHz mono WAV.
        let tmp = NamedTempFile::new().unwrap();
        write_wav(tmp.path(), 16_000, 1, 1.0);

        // Sidecar reports a positive value — trust it.
        assert_eq!(
            effective_parakeet_audio_duration_ms(Some(5.0), tmp.path()),
            Some(5000)
        );

        // Sidecar reports zero — fall back to WAV header (~1000 ms).
        let from_zero = effective_parakeet_audio_duration_ms(Some(0.0), tmp.path())
            .expect("should fall back to WAV header");
        assert!(
            (990..=1010).contains(&from_zero),
            "expected ~1000 ms from WAV header, got {from_zero}"
        );

        // Sidecar absent — fall back to WAV header (~1000 ms).
        let from_none = effective_parakeet_audio_duration_ms(None, tmp.path())
            .expect("should fall back to WAV header");
        assert!(
            (990..=1010).contains(&from_none),
            "expected ~1000 ms from WAV header, got {from_none}"
        );

        // Sidecar absent + nonexistent path — returns None, no panic.
        assert_eq!(
            effective_parakeet_audio_duration_ms(None, Path::new("/nonexistent/file.wav")),
            None
        );
    }
    #[test]
    fn cloud_translate_to_english_rejected_for_unsupported_engines() {
        use crate::cloud_stt::CloudProvider;

        // No curated cloud provider supports translation; each must reject a
        // translate-to-English request instead of returning source-language
        // text that TranscriptionResult::new would mislabel as English.
        for provider in CloudProvider::ALL {
            let err = ensure_cloud_task_supported(*provider, true, TranscriptionSource::AudioFile)
                .expect_err("translate-to-English must be rejected on cloud");
            assert_eq!(err.code, TranscriptionErrorCode::EngineUnavailable);
            assert!(
                !err.retryable,
                "an unsupported task must not be flagged retryable"
            );
            assert!(
                err.user_message.contains("translate to English"),
                "message should name the unsupported task: {}",
                err.user_message
            );
            assert!(
                err.user_message.contains(provider.display_name()),
                "message should name the provider: {}",
                err.user_message
            );
        }

        // A plain transcribe task is always accepted on every cloud provider.
        for provider in CloudProvider::ALL {
            ensure_cloud_task_supported(*provider, false, TranscriptionSource::AudioFile)
                .expect("transcribe task must be accepted on cloud");
        }
    }

    #[tokio::test(start_paused = true)]
    async fn a_parakeet_compile_tells_the_user_once_and_still_delivers_the_take() {
        let told = std::cell::Cell::new(0);
        let compile = async {
            tokio::time::sleep(std::time::Duration::from_secs(106)).await;
            "loaded"
        };

        let result = tell_if_slow(
            compile,
            PARAKEET_PREPARING_AFTER,
            || true,
            || told.set(told.get() + 1),
        )
        .await;

        assert_eq!(result, "loaded");
        assert_eq!(told.get(), 1);
    }

    #[tokio::test(start_paused = true)]
    async fn a_take_stopped_during_a_model_switch_is_told_within_about_two_seconds() {
        let start = tokio::time::Instant::now();
        let told_at = std::cell::Cell::new(None);
        let rest_of_a_switch_load = async {
            tokio::time::sleep(std::time::Duration::from_secs(4)).await;
            "loaded"
        };

        let result = tell_if_slow(
            rest_of_a_switch_load,
            PARAKEET_PREPARING_AFTER,
            || true,
            || told_at.set(Some(start.elapsed().as_secs())),
        )
        .await;

        assert_eq!(result, "loaded");
        assert_eq!(told_at.get(), Some(2));
    }

    #[tokio::test(start_paused = true)]
    async fn a_warm_parakeet_load_shows_nothing() {
        let told = std::cell::Cell::new(false);
        let warm = async {
            tokio::time::sleep(std::time::Duration::from_millis(700)).await;
            "loaded"
        };

        let result = tell_if_slow(warm, PARAKEET_PREPARING_AFTER, || true, || told.set(true)).await;

        assert_eq!(result, "loaded");
        assert!(!told.get());
    }

    #[tokio::test(start_paused = true)]
    async fn a_wait_behind_another_job_shows_nothing_until_the_load_itself_runs() {
        let start = tokio::time::Instant::now();
        let told_at = std::cell::Cell::new(None);
        let queued_then_compile = async {
            tokio::time::sleep(std::time::Duration::from_secs(120)).await;
            "loaded"
        };
        let loading = || start.elapsed() >= std::time::Duration::from_secs(40);

        let result = tell_if_slow(
            queued_then_compile,
            PARAKEET_PREPARING_AFTER,
            loading,
            || told_at.set(Some(start.elapsed().as_secs())),
        )
        .await;

        assert_eq!(result, "loaded");
        assert_eq!(told_at.get(), Some(40));
    }

    #[tokio::test(start_paused = true)]
    async fn a_long_wait_with_no_load_running_shows_nothing() {
        let told = std::cell::Cell::new(false);
        let behind_a_file_job = async {
            tokio::time::sleep(std::time::Duration::from_secs(90)).await;
            "loaded"
        };

        let result = tell_if_slow(
            behind_a_file_job,
            PARAKEET_PREPARING_AFTER,
            || false,
            || told.set(true),
        )
        .await;

        assert_eq!(result, "loaded");
        assert!(!told.get());
    }

    #[tokio::test(start_paused = true)]
    async fn an_aborted_take_leaves_no_watchdog_to_cancel_the_next_one() {
        let cancelled = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
        let flag = cancelled.clone();
        let watchdog = super::AbortOnDrop(tokio::spawn(async move {
            tokio::time::sleep(std::time::Duration::from_secs(180)).await;
            flag.store(true, std::sync::atomic::Ordering::SeqCst);
        }));
        let take = tokio::spawn(async move {
            let _watchdog = watchdog;
            std::future::pending::<()>().await;
        });

        take.abort();
        let _ = take.await;
        tokio::time::sleep(std::time::Duration::from_secs(600)).await;

        assert!(!cancelled.load(std::sync::atomic::Ordering::SeqCst));
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn a_short_parakeet_dictation_outlasts_two_measured_compiles() {
        let measured_compile = std::time::Duration::from_secs(106);
        let parakeet = super::ActiveEngineSelection::Parakeet {
            model_name: "parakeet-tdt-0.6b-v3".to_string(),
        };
        let budget = super::transcription_watchdog_budget(Some(5_000))
            + super::preparation_allowance(&parakeet, &TimeoutPolicy::Interactive);
        assert!(budget > measured_compile * 2 + std::time::Duration::from_secs(60));
        assert_eq!(
            super::preparation_allowance(&parakeet, &TimeoutPolicy::Upload),
            std::time::Duration::ZERO
        );
    }

    #[tokio::test]
    async fn a_windowed_upload_returns_every_windows_text_in_order() {
        // Four 4.1 s spans of speech, each at its own constant level, with a
        // 0.4 s pause after each: 5 s windows cut in the pauses, one span per
        // window, and a window's level names the span it holds.
        const RATE: usize = 16_000;
        const SPANS: usize = 4;
        let level = |span: usize| (span as i16 + 1) * 1_000;
        let file = NamedTempFile::new().unwrap();
        {
            let spec = WavSpec {
                channels: 1,
                sample_rate: RATE as u32,
                bits_per_sample: 16,
                sample_format: SampleFormat::Int,
            };
            let mut writer = WavWriter::create(file.path(), spec).unwrap();
            for span in 0..SPANS {
                for _ in 0..RATE * 41 / 10 {
                    writer.write_sample(level(span)).unwrap();
                }
                for _ in 0..RATE * 4 / 10 {
                    writer.write_sample(0i16).unwrap();
                }
            }
            writer.finalize().unwrap();
        }
        let windows =
            crate::transcription::upload_windows::Windows::open_with(file.path(), RATE * 5)
                .unwrap()
                .unwrap();
        let job = TranscriptionJob {
            source: TranscriptionSource::AudioFile,
            engine: "whisper".into(),
            model: "base".into(),
            spoken_language: None,
            task: TranscriptionTask::Transcribe,
        };
        // The fake engine names the span whose audio it was given.
        let heard = |path: &Path| -> String {
            let loudest = hound::WavReader::open(path)
                .unwrap()
                .samples::<i16>()
                .map(|sample| sample.unwrap())
                .max()
                .unwrap();
            let spans = (0..SPANS)
                .filter(|&span| level(span) == loudest)
                .map(|span| format!("w{span}"))
                .collect::<Vec<_>>();
            assert_eq!(spans.len(), 1, "one span per window");
            spans[0].clone()
        };
        let mut seen_previous = Vec::new();
        let joined = decode_windows(
            windows,
            &job,
            &CancellationToken::new(),
            TranscriptionSource::AudioFile,
            |path, previous| {
                seen_previous.push(previous);
                let result = TranscriptionResult::new(&job, heard(&path));
                async move { Ok((result, Duration::ZERO)) }
            },
        )
        .await
        .unwrap();
        let expected = (0..SPANS)
            .map(|span| format!("w{span}"))
            .collect::<Vec<_>>();
        assert_eq!(joined.raw_text, "w0 w1 w2 w3");
        assert_eq!(joined.raw_text, expected.join(" "));
        let mut previous = vec![String::new()];
        previous.extend(expected[..SPANS - 1].iter().cloned());
        assert_eq!(seen_previous, previous, "each window sees the one before");
    }
}
