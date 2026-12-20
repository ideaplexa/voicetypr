//! Stop-path wiring for router v2. The policy is pure in
//! `recognition::router_v2`; this module owns settings/app-state access and the
//! single bounded execution on the already-captured audio.
use super::*;
use crate::recognition::router::Facts;
use crate::recognition::router_v2::{
    automatic_target_allowed, engine_covers_all, evaluate_reroute, plan_multilingual_for_primary,
    ComputeTarget, PlannedEngine,
};
use crate::recording::origin::Origin;
use crate::transcription::engines::resolve_engine_for_model;

fn bound_compute(origin: &Origin) -> ComputeTarget {
    match origin {
        Origin::Local => ComputeTarget::Local,
        Origin::Cloud(_) => ComputeTarget::Cloud,
        Origin::Peer(_) | Origin::Unknown => ComputeTarget::Remote,
    }
}

fn wav_duration_ms(path: &Path) -> Option<u64> {
    let reader = hound::WavReader::open(path).ok()?;
    let spec = reader.spec();
    if spec.sample_rate == 0 || spec.channels == 0 {
        return None;
    }
    // hound's duration is already per-channel frames, independent of channel count.
    let frames = u64::from(reader.duration());
    Some(frames.saturating_mul(1_000) / u64::from(spec.sample_rate))
}

fn target_job(
    app: &AppHandle,
    job: &TranscriptionJob,
    target: &ActiveEngineSelection,
    language: &str,
) -> Option<TranscriptionJob> {
    let resolution = crate::commands::speech_language::resolve_for_source(
        app,
        target.engine_name(),
        target.model_name(),
        language,
    );
    let honoured_or_detects = resolution.honoured()
        || matches!(
            resolution,
            crate::menu::languages::LanguageResolution::AutoDetects { .. }
        );
    if !honoured_or_detects {
        return None;
    }
    let mut job = job.clone();
    job.engine = target.engine_name().to_owned();
    job.model = target.model_name().to_owned();
    job.spoken_language = resolution.used().map(str::to_owned);
    Some(job)
}

fn origin_cloud_key(origin: &Origin, app: &AppHandle) -> Option<String> {
    let Origin::Cloud(provider_id) = origin else {
        return None;
    };
    let provider = crate::cloud_stt::CloudProvider::from_id(provider_id)?;
    crate::secure_store::secure_has(app, provider.key_name())
        .unwrap_or(false)
        .then(|| provider.id().to_owned())
}

/// Evaluate at most one mismatch reroute and, when explicitly enabled, execute
/// it before delivery. Every failure mode keeps the primary transcript. No
/// transcript text, audio path or provider error detail is logged here.
#[allow(clippy::too_many_arguments)]
pub(super) async fn apply(
    app: &AppHandle,
    primary_engine: &ActiveEngineSelection,
    job: &TranscriptionJob,
    path: &Path,
    whisper_pcm: Option<voicetypr_speech::SealedCapture>,
    generation: u64,
    stop_requested: Instant,
    config: &RecordingConfig,
    primary: Result<TranscriptionResult, TranscriptionFailure>,
) -> Result<TranscriptionResult, TranscriptionFailure> {
    let primary_result = match primary {
        Ok(result) => result,
        Err(failure) => return Err(failure),
    };
    if crate::recording::headless::is(generation)
        || matches!(primary_engine, ActiveEngineSelection::Remote { .. })
    {
        return Ok(primary_result);
    }

    let spoken_strings = if config.spoken_languages.is_empty() {
        crate::commands::settings::normalize_spoken_languages(
            Vec::new(),
            config.language.requested(),
        )
    } else {
        config.spoken_languages.clone()
    };
    // The common paths must stay exactly v1-cheap: one declared language, or
    // a primary that natively covers them all, cannot reroute. In particular
    // shadow mode must not turn every stop into a model-inventory scan.
    if spoken_strings.len() <= 1
        || engine_covers_all(
            primary_engine.engine_name(),
            primary_engine.model_name(),
            &spoken_strings,
        )
    {
        return Ok(primary_result);
    }

    let origin = Origin::for_take(generation);
    let bound = bound_compute(&origin);
    let cloud_allowed = matches!(origin, Origin::Cloud(_));
    let cloud_ids = origin_cloud_key(&origin, app)
        .into_iter()
        .collect::<Vec<_>>();
    let cloud_keys = cloud_ids.iter().map(String::as_str).collect::<Vec<_>>();
    let downloaded = crate::recognition::downloaded_local_models(app, true, true).await;
    let machine = crate::recognition::current_machine(app).await;
    let spoken = spoken_strings
        .iter()
        .map(String::as_str)
        .collect::<Vec<_>>();
    let facts = Facts {
        machine,
        language: config.language.requested(),
        spoken: &spoken,
        downloaded: &downloaded,
        cloud_keys: &cloud_keys,
        cloud_allowed,
    };
    let primary_choice =
        PlannedEngine::runtime(primary_engine.engine_name(), primary_engine.model_name());
    let plan = plan_multilingual_for_primary(&facts, primary_choice);
    let Some(audio_duration_ms) = primary_result
        .timings
        .audio_duration_ms
        .or_else(|| wav_duration_ms(path))
    else {
        return Ok(primary_result);
    };
    let primary_language = primary_result
        .transcript_language
        .as_deref()
        .or(primary_result.spoken_language.as_deref())
        .or(job.spoken_language.as_deref())
        .unwrap_or("");
    let decision = evaluate_reroute(
        &plan,
        &primary_result.raw_text,
        primary_language,
        audio_duration_ms,
    );
    let Some((target, reason, language)) = decision.reroute() else {
        return Ok(primary_result);
    };
    let target = target.clone();
    let language = language.to_owned();

    let exact_binding_allows = origin.allows_retry(Some(&target.engine), false);
    let permitted = automatic_target_allowed(bound, &target, cloud_allowed) && exact_binding_allows;
    if !permitted {
        return Ok(primary_result);
    }
    if !config.auto_router_v2_reroute_enabled {
        log::info!(
            "router_v2_shadow=would_reroute reason={} target_engine={} target_model={}",
            reason.code(),
            target.engine,
            target.model
        );
        return Ok(primary_result);
    }

    let app_state = app.state::<AppState>();
    if app_state.is_take_cancelled(generation) || crate::recording::take::abandoned(generation) {
        return Ok(primary_result);
    }
    let target_engine =
        match resolve_engine_for_model(app, &target.model, Some(target.engine.as_str())).await {
            Ok(engine) if engine.engine_name() == target.engine => engine,
            _ => {
                log::info!("router_v2_active=keep reason=target_unavailable");
                return Ok(primary_result);
            }
        };
    let Some(target_job) = target_job(app, job, &target_engine, &language) else {
        log::info!("router_v2_active=keep reason=target_language_unsupported");
        return Ok(primary_result);
    };
    let audio = TranscriptionAudio::desktop(path.to_owned(), whisper_pcm);
    let mut request = match super::stop::build_desktop_transcription_request(
        app,
        &target_engine,
        &target_job,
        audio,
        generation,
    ) {
        Ok(request) => request,
        Err(_) => {
            log::info!("router_v2_active=keep reason=request_unavailable");
            return Ok(primary_result);
        }
    };

    let elapsed = stop_requested.elapsed();
    let Some(remaining) = crate::audio::recorder::STOP_JOIN_TIMEOUT.checked_sub(elapsed) else {
        log::info!("router_v2_active=skip reason=stop_budget");
        return Ok(primary_result);
    };
    if remaining < Duration::from_millis(250) {
        log::info!("router_v2_active=skip reason=stop_budget");
        return Ok(primary_result);
    }

    log::info!(
        "router_v2_active=attempt reason={} target_engine={} target_model={}",
        reason.code(),
        target.engine,
        target.model
    );
    // The retry gets its own token so the stop budget can terminate it without
    // poisoning the completed primary take. A user discard still propagates
    // through the take token immediately.
    let parent_cancellation = app_state.cancellation_for(generation);
    let reroute_cancellation = crate::transcription::request::CancellationToken::new();
    request.cancellation = reroute_cancellation.clone();
    let attempt = transcribe_with_app(app, request);
    tokio::pin!(attempt);
    let rerouted = tokio::select! {
        outcome = &mut attempt => Some(outcome),
        _ = parent_cancellation.cancelled() => {
            reroute_cancellation.cancel();
            None
        }
        _ = tokio::time::sleep(remaining) => {
            reroute_cancellation.time_out();
            None
        }
    };
    match rerouted {
        Some(Ok(result)) if !result.raw_text.trim().is_empty() => {
            if app_state.is_take_cancelled(generation)
                || crate::recording::take::abandoned(generation)
            {
                return Ok(primary_result);
            }
            log::info!("router_v2_active=rerouted reason={}", reason.code());
            Ok(result)
        }
        Some(Ok(_)) => {
            log::info!("router_v2_active=keep reason=empty_target");
            Ok(primary_result)
        }
        Some(Err(_)) => {
            log::info!("router_v2_active=keep reason=target_failed");
            Ok(primary_result)
        }
        None => {
            log::info!("router_v2_active=keep reason=target_bounded");
            Ok(primary_result)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn wav_duration_counts_frames_not_interleaved_samples() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("stereo.wav");
        let spec = hound::WavSpec {
            channels: 2,
            sample_rate: 16_000,
            bits_per_sample: 16,
            sample_format: hound::SampleFormat::Int,
        };
        let mut writer = hound::WavWriter::create(&path, spec).unwrap();
        for _ in 0..16_000 {
            writer.write_sample(0i16).unwrap();
            writer.write_sample(0i16).unwrap();
        }
        writer.finalize().unwrap();
        assert_eq!(wav_duration_ms(&path), Some(1_000));
    }

    #[test]
    fn unknown_and_peer_origins_are_fail_closed_for_automatic_compute() {
        assert_eq!(bound_compute(&Origin::Unknown), ComputeTarget::Remote);
        assert_eq!(bound_compute(&Origin::Peer([7; 32])), ComputeTarget::Remote);
        assert_eq!(bound_compute(&Origin::Local), ComputeTarget::Local);
        assert_eq!(
            bound_compute(&Origin::Cloud("soniox".into())),
            ComputeTarget::Cloud
        );
    }
}
