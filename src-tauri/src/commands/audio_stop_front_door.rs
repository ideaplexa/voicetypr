//! Front-door stop-path audio routing.
//!
//! Runs tinylid before decoding (about 12 ms) with the same declared-language
//! candidates and `PauseSplitter` rules as the live path. A take with a
//! Parakeet + TinyASR plan decodes each detected stretch with the engine the
//! fixed key-down plan assigns it; a single-engine Whisper/Cohere take gets
//! the detected concrete language hint instead of `"auto"`. Any second-engine
//! failure falls back to decoding the full recording with the primary model.

use super::*;
use crate::recognition::audio_routing::{
    combine_pieces, dominant_language, needs_split, plan_for_take, route_stretches,
    AudioRoutingPlan, RoutedStretch, StretchPiece, StretchTarget,
};

pub(super) enum PreDecode {
    Continue(TranscriptionJob),
    Done(Result<TranscriptionResult, TranscriptionFailure>),
}

/// The plan fixed at key-down, or a rebuild against the engine actually chosen
/// at stop (for example a Whisper fallback model). Installed packs are only
/// consulted for an automatic multi-language take.
pub(super) fn take_plan(
    app: &AppHandle,
    engine: &ActiveEngineSelection,
    config: &RecordingConfig,
    generation: u64,
) -> AudioRoutingPlan {
    if let Some(plan) = crate::recording::take::audio_plan(TakeId::new(generation)) {
        if plan.primary.engine == engine.engine_name() && plan.primary.model == engine.model_name()
        {
            return plan;
        }
        return plan_for_take(
            engine.engine_name(),
            engine.model_name(),
            &plan.requested,
            &plan.spoken,
            &installed_packs(app, &plan.requested, &plan.spoken),
        );
    }
    let requested = config.language.requested();
    let spoken = if config.spoken_languages.is_empty() {
        vec![requested.to_owned()]
    } else {
        config.spoken_languages.clone()
    };
    plan_for_take(
        engine.engine_name(),
        engine.model_name(),
        requested,
        &spoken,
        &installed_packs(app, requested, &spoken),
    )
}

fn installed_packs(
    app: &AppHandle,
    requested: &str,
    spoken: &[String],
) -> Vec<&'static crate::tinyasr::catalog::Asset> {
    if !requested.trim().eq_ignore_ascii_case("auto") || spoken.len() < 2 {
        return Vec::new();
    }
    crate::tinyasr::manager::root(app)
        .map(|dir| crate::tinyasr::manager::installed(&dir))
        .unwrap_or_default()
}

/// Consumes a cross-engine live final when the live session heard the whole
/// take. A missing or failed live session returns `None` and the stop path
/// decodes the recording.
pub(super) async fn take_cross_live_final(
    app: &AppHandle,
    engine: &ActiveEngineSelection,
    job: &TranscriptionJob,
    path: &Path,
    generation: u64,
    plan: &AudioRoutingPlan,
) -> Option<Result<TranscriptionResult, TranscriptionFailure>> {
    let vocabulary =
        crate::writing::vocabulary_scope::load(app, Some(generation)).unwrap_or_default();
    let token = app.state::<AppState>().cancellation_for(generation);
    let phrases = |language: &str| crate::tinyasr::engine::context_phrases(&vocabulary, language);
    let heard = crate::tinyasr::live::FINALS
        .take(generation, &plan.requested, phrases, &token)
        .await?;
    let crate::tinyasr::live::Final {
        text,
        language,
        phrases,
        revoked,
    } = heard;
    let (engine_name, model_name) = if plan.target_for(&language) == StretchTarget::TinyAsr {
        ("tinyasr".to_string(), "tinyasr".to_string())
    } else {
        (
            engine.engine_name().to_string(),
            engine.model_name().to_string(),
        )
    };
    if engine_name == "tinyasr" {
        let spoken = language.clone();
        drop(tauri::async_runtime::spawn_blocking(move || {
            crate::tinyasr::engine::lock().remember_language(spoken, &revoked, generation);
        }));
    }
    let mut live_job = job.clone();
    live_job.engine = engine_name.clone();
    live_job.model = model_name;
    live_job.spoken_language = Some(language.clone());
    let duration_path = path.to_path_buf();
    let duration = tokio::task::spawn_blocking(move || wav_duration_ms(&duration_path))
        .await
        .ok()
        .flatten();
    let mut result = TranscriptionResult::new(&live_job, text)
        .with_transcript_language(Some(language.clone()))
        .with_audio_duration_ms(duration);
    result.timings.processing_duration_ms = Some(0);
    log::info!(
        "audio_route_live_final: engine={} language={} phrases={}",
        engine_name,
        language,
        phrases.len()
    );
    Some(Ok(result))
}

/// Runs front-door LID before the primary decode. Returns `Continue` with a
/// possibly hinted job, or `Done` when the take was split across engines.
#[allow(clippy::too_many_arguments)]
pub(super) async fn pre_decode(
    app: &AppHandle,
    engine: &ActiveEngineSelection,
    job: &TranscriptionJob,
    path: &Path,
    whisper_pcm: Option<&voicetypr_speech::SealedCapture>,
    generation: u64,
    config: &RecordingConfig,
    plan: &AudioRoutingPlan,
) -> PreDecode {
    if !plan.detect || plan.primary.engine == "tinyasr" {
        return PreDecode::Continue(job.clone());
    }
    let path_owned = path.to_path_buf();
    let capture = whisper_pcm.cloned();
    let audio = tokio::task::spawn_blocking(move || samples16k(&path_owned, capture.as_ref()))
        .await
        .ok()
        .flatten();
    let Some(audio) = audio.map(Arc::new) else {
        return PreDecode::Continue(job.clone());
    };
    let Ok(dir) = crate::tinyasr::manager::root(app) else {
        return PreDecode::Continue(job.clone());
    };
    let spoken = if plan.spoken.is_empty() {
        config.spoken_languages.clone()
    } else {
        plan.spoken.clone()
    };
    let lid_dir = dir.clone();
    let lid_audio = audio.clone();
    let stretches = match tokio::task::spawn_blocking(move || {
        crate::tinyasr::detect::detect_stretches(&lid_dir, &lid_audio, &spoken)
    })
    .await
    {
        Ok(Ok(Some(stretches))) if !stretches.is_empty() => stretches,
        _ => return PreDecode::Continue(job.clone()),
    };
    let routed = route_stretches(plan, &stretches);
    if job.task == crate::transcription::TranscriptionTask::Transcribe && needs_split(&routed) {
        return PreDecode::Done(
            decode_split(
                app,
                engine,
                job,
                path,
                whisper_pcm,
                generation,
                config,
                plan,
                &routed,
                audio.as_slice(),
            )
            .await,
        );
    }
    let Some(dominant) = dominant_language(&routed) else {
        return PreDecode::Continue(job.clone());
    };
    let mut hinted = job.clone();
    if let Some(hint) = plan.hint_for(&dominant) {
        hinted.spoken_language = Some(hint);
    }
    log::info!(
        "audio_route_hint: engine={} language={} stretches={}",
        engine.engine_name(),
        dominant,
        routed.len()
    );
    PreDecode::Continue(hinted)
}

#[allow(clippy::too_many_arguments)]
async fn decode_split(
    app: &AppHandle,
    engine: &ActiveEngineSelection,
    job: &TranscriptionJob,
    path: &Path,
    whisper_pcm: Option<&voicetypr_speech::SealedCapture>,
    generation: u64,
    config: &RecordingConfig,
    plan: &AudioRoutingPlan,
    routed: &[RoutedStretch],
    audio: &[f32],
) -> Result<TranscriptionResult, TranscriptionFailure> {
    let started = Instant::now();
    let hint = dominant_language(routed);
    let mut results = Vec::new();
    let mut pieces = Vec::new();
    let mut processing_ms = 0u64;
    for stretch in routed {
        if app.state::<AppState>().is_take_cancelled(generation) {
            return Err(cancelled_failure());
        }
        let start = stretch.start.min(audio.len());
        let end = stretch.end.min(audio.len());
        if end <= start {
            continue;
        }
        let use_tinyasr =
            stretch.target == StretchTarget::TinyAsr && plan.pack_for(&stretch.language).is_some();
        let active = if use_tinyasr {
            ActiveEngineSelection::TinyAsr
        } else {
            engine.clone()
        };
        let spoken_language = if use_tinyasr {
            Some(stretch.language.clone())
        } else {
            plan.hint_for(&stretch.language)
                .or_else(|| job.spoken_language.clone())
        };
        let sub_job = TranscriptionJob {
            source: job.source,
            engine: active.engine_name().to_string(),
            model: active.model_name().to_string(),
            spoken_language,
            task: job.task,
        };
        let slice = audio[start..end].to_vec();
        let temp = match tokio::task::spawn_blocking(move || write_temp_wav(&slice)).await {
            Ok(Ok(temp)) => temp,
            _ => {
                return fallback_primary(
                    app,
                    engine,
                    job,
                    path,
                    whisper_pcm,
                    generation,
                    config,
                    hint.as_deref(),
                    plan,
                )
                .await;
            }
        };
        let audio_input = TranscriptionAudio::desktop(temp.path().to_owned(), None);
        let Ok(request) = build_desktop_transcription_request(
            app,
            &active,
            &sub_job,
            audio_input,
            &config.spoken_languages,
            generation,
        ) else {
            return fallback_primary(
                app,
                engine,
                job,
                path,
                whisper_pcm,
                generation,
                config,
                hint.as_deref(),
                plan,
            )
            .await;
        };
        match crate::transcription::executor::transcribe_with_app(app, request).await {
            Ok(result) => {
                if let Some(ms) = result.timings.processing_duration_ms {
                    processing_ms = processing_ms.saturating_add(ms);
                }
                pieces.push(StretchPiece {
                    language: stretch.language.clone(),
                    text: result.raw_text.clone(),
                    speech: stretch.speech,
                    engine: result.engine.clone(),
                    model: result.model.clone(),
                });
                results.push(result);
            }
            Err(error)
                if error.code == crate::transcription::error::TranscriptionErrorCode::Cancelled =>
            {
                return Err(desktop_failure_from_transcription_error(error));
            }
            Err(_) => {
                return fallback_primary(
                    app,
                    engine,
                    job,
                    path,
                    whisper_pcm,
                    generation,
                    config,
                    hint.as_deref(),
                    plan,
                )
                .await;
            }
        }
    }
    let Some(combined) = combine_pieces(&pieces) else {
        return fallback_primary(
            app,
            engine,
            job,
            path,
            whisper_pcm,
            generation,
            config,
            hint.as_deref(),
            plan,
        )
        .await;
    };
    let mut result = results.swap_remove(combined.dominant);
    result.raw_text = combined.text;
    result.engine = combined.engine;
    result.model = combined.model;
    result.spoken_language = Some(combined.language.clone());
    result.transcript_language = Some(
        if job.task == crate::transcription::TranscriptionTask::TranslateToEnglish {
            "en".to_string()
        } else {
            combined.language.clone()
        },
    );
    result.segments = None;
    result.words = None;
    result.timings.audio_duration_ms = Some((audio.len() as u64).saturating_mul(1000) / 16_000);
    result.timings.processing_duration_ms =
        Some(processing_ms.max(started.elapsed().as_millis() as u64));
    log::info!(
        "audio_route_split: stretches={} language={} engine={}",
        pieces.len(),
        result.spoken_language.as_deref().unwrap_or(""),
        result.engine
    );
    Ok(result)
}

#[allow(clippy::too_many_arguments)]
async fn fallback_primary(
    app: &AppHandle,
    engine: &ActiveEngineSelection,
    job: &TranscriptionJob,
    path: &Path,
    whisper_pcm: Option<&voicetypr_speech::SealedCapture>,
    generation: u64,
    config: &RecordingConfig,
    hint: Option<&str>,
    plan: &AudioRoutingPlan,
) -> Result<TranscriptionResult, TranscriptionFailure> {
    log::info!("audio_route_fallback: engine={}", engine.engine_name());
    let mut sub_job = job.clone();
    if let Some(hint) = hint.and_then(|language| plan.hint_for(language)) {
        sub_job.spoken_language = Some(hint);
    }
    let audio = TranscriptionAudio::desktop(path.to_owned(), whisper_pcm.cloned());
    let request = build_desktop_transcription_request(
        app,
        engine,
        &sub_job,
        audio,
        &config.spoken_languages,
        generation,
    )?;
    crate::transcription::executor::transcribe_with_app(app, request)
        .await
        .map_err(desktop_failure_from_transcription_error)
}

fn write_temp_wav(samples: &[f32]) -> Result<crate::recording::file_jobs::TempAudio, ()> {
    let temp = crate::recording::file_jobs::TempAudio::new().map_err(|_| ())?;
    let spec = hound::WavSpec {
        channels: 1,
        sample_rate: 16_000,
        bits_per_sample: 16,
        sample_format: hound::SampleFormat::Int,
    };
    let mut writer = hound::WavWriter::create(temp.path(), spec).map_err(|_| ())?;
    for sample in samples {
        let value = (sample.clamp(-1.0, 1.0) * 32768.0).round() as i16;
        writer.write_sample(value).map_err(|_| ())?;
    }
    writer.finalize().map_err(|_| ())?;
    Ok(temp)
}

fn samples16k(
    path: &Path,
    whisper_pcm: Option<&voicetypr_speech::SealedCapture>,
) -> Option<Vec<f32>> {
    if let Some(capture) = whisper_pcm {
        if let voicetypr_speech::AudioPayload::Pcm16kMono(samples) = capture.payload() {
            return Some(
                samples
                    .iter()
                    .map(|sample| f32::from(*sample) / 32768.0)
                    .collect(),
            );
        }
    }
    crate::audio::normalizer::read_pre_gain_pcm(path).ok()
}

fn wav_duration_ms(path: &Path) -> Option<u64> {
    let reader = hound::WavReader::open(path).ok()?;
    let spec = reader.spec();
    if spec.sample_rate == 0 || spec.channels == 0 {
        return None;
    }
    let frames = u64::from(reader.duration());
    Some(frames.saturating_mul(1000) / u64::from(spec.sample_rate))
}

fn cancelled_failure() -> TranscriptionFailure {
    desktop_failure_from_transcription_error(crate::transcription::error::TranscriptionError::new(
        crate::transcription::error::TranscriptionErrorCode::Cancelled,
        crate::transcription::TranscriptionSource::DesktopRecording,
        "Transcription cancelled",
    ))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::recognition::audio_routing::{route_stretches, DetectedStretch};
    use crate::tinyasr::catalog::pack;

    fn plan() -> AudioRoutingPlan {
        plan_for_take(
            "parakeet",
            "parakeet-ultra",
            "auto",
            &["en".to_owned(), "bn".to_owned()],
            &[pack("bn").unwrap()],
        )
    }

    #[test]
    fn en_stretch_routes_to_parakeet_and_bn_stretch_to_tinyasr() {
        let plan = plan();
        let stretches = [
            DetectedStretch {
                start: 0,
                end: 16_000,
                speech: 12_000,
                language: "en".into(),
            },
            DetectedStretch {
                start: 24_000,
                end: 56_000,
                speech: 28_000,
                language: "bn".into(),
            },
        ];
        let routed = route_stretches(&plan, &stretches);
        assert_eq!(routed[0].target, StretchTarget::Primary);
        assert_eq!(routed[1].target, StretchTarget::TinyAsr);
        assert!(needs_split(&routed));
        assert_eq!(dominant_language(&routed).as_deref(), Some("bn"));
    }

    #[test]
    fn whisper_single_engine_take_gets_a_concrete_hint_instead_of_auto() {
        let plan = plan_for_take(
            "whisper",
            "large-v3-turbo",
            "auto",
            &["en".to_owned(), "de".to_owned()],
            &[],
        );
        assert!(plan.detect);
        assert_eq!(plan.hint_for("de"), Some("de".to_owned()));
        assert_eq!(plan.hint_for("auto"), None);
    }

    #[test]
    fn a_failed_split_has_no_combined_text_and_falls_back_to_the_full_primary() {
        // An empty split result triggers `fallback_primary`, which decodes the
        // complete recording; no audio is dropped.
        assert!(combine_pieces(&[]).is_none());
        let plan = plan();
        assert_eq!(plan.hint_for("bn"), None);
        assert_eq!(plan.hint_for("en"), Some("en".to_owned()));
    }
}
