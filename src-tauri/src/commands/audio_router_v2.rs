//! Stop-path wiring for router v2. The policy is pure in
//! `recognition::router_v2`; this module owns settings/app-state access and the
//! single bounded execution on the already-captured audio.
use super::*;
use crate::recognition::router::Facts;
use crate::recognition::router_v2::{
    automatic_target_allowed, engine_covers_all, evaluate_reroute, plan_multilingual_for_primary,
    ComputeTarget, MultiLanguagePlan, PlannedEngine,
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

fn filter_plan_for_bound(
    plan: MultiLanguagePlan,
    bound: ComputeTarget,
    cloud_allowed: bool,
    origin: &Origin,
) -> MultiLanguagePlan {
    match plan {
        MultiLanguagePlan::PrimaryWithAlternates {
            primary,
            alternates,
            spoken,
        } => MultiLanguagePlan::PrimaryWithAlternates {
            primary,
            alternates: alternates
                .into_iter()
                .filter(|target| {
                    automatic_target_allowed(bound, target, cloud_allowed)
                        && origin.allows_retry(Some(&target.engine), false)
                })
                .collect(),
            spoken,
        },
        other => other,
    }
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

fn concrete_cloud_model(
    app: &AppHandle,
    provider: crate::cloud_stt::CloudProvider,
    requested: &str,
) -> String {
    let requested = requested.trim();
    if let Some(catalog) = provider.model_by_id(requested) {
        return catalog.id.to_owned();
    }
    if !requested.is_empty() && !requested.eq_ignore_ascii_case(provider.id()) {
        return requested.to_owned();
    }
    provider.selected_model(app).id.to_owned()
}

fn active_cloud_model(app: &AppHandle, engine: &ActiveEngineSelection) -> Option<String> {
    let ActiveEngineSelection::Cloud {
        provider,
        model_name,
    } = engine
    else {
        return None;
    };
    Some(concrete_cloud_model(app, *provider, model_name))
}

fn configured_cloud_models(app: &AppHandle, cloud_ids: &[String]) -> Vec<(String, String)> {
    cloud_ids
        .iter()
        .filter_map(|provider_id| {
            crate::cloud_stt::CloudProvider::from_id(provider_id).map(|provider| {
                (
                    provider.id().to_owned(),
                    provider.selected_model(app).id.to_owned(),
                )
            })
        })
        .collect()
}

/// Retry attempt cap. It is deliberately much smaller than the whole stop join
/// timeout; the cooperative-cancellation grace is reserved separately when the
/// remaining stop headroom is converted into an attempt budget.
const REROUTE_RETRY_BUDGET: Duration = Duration::from_secs(3);
const REROUTE_CANCEL_GRACE: Duration = Duration::from_millis(250);
const REROUTE_MIN_ATTEMPT: Duration = Duration::from_millis(250);

fn retry_budget(elapsed: Duration) -> Option<Duration> {
    let remaining = crate::audio::recorder::STOP_JOIN_TIMEOUT.checked_sub(elapsed)?;
    let attempt = remaining
        .saturating_sub(REROUTE_CANCEL_GRACE)
        .min(REROUTE_RETRY_BUDGET);
    (attempt >= REROUTE_MIN_ATTEMPT).then_some(attempt)
}

enum RetryOutcome<T> {
    Completed(T),
    JoinFailed,
    UserCancelled,
    TimedOut,
}

enum RetryRace<T> {
    Completed(Result<T, tokio::task::JoinError>),
    UserCancelled,
    TimedOut,
}

fn abort_gpu_sidecar_for_retry(
    app: Option<&AppHandle>,
    cancellation: &crate::transcription::request::CancellationToken,
) {
    if let Some(client) =
        app.and_then(|app| app.try_state::<crate::whisper::gpu_sidecar::GpuSidecarClient>())
    {
        client.abort_request(&cancellation.as_arc());
    }
}

/// Race the spawned retry against immediate parent cancellation and its own
/// bounded deadline, then give cooperative cancellation a short chance to
/// finish. A straggler is reaped by a detached join task rather than dropped
/// unobserved, while the completed primary take stays clean.
async fn supervise_retry<T: Send + 'static>(
    mut handle: tokio::task::JoinHandle<T>,
    parent_cancellation: crate::transcription::request::CancellationToken,
    retry_cancellation: crate::transcription::request::CancellationToken,
    budget: Duration,
    app: Option<&AppHandle>,
) -> RetryOutcome<T> {
    let race = tokio::select! {
        biased;
        _ = parent_cancellation.cancelled() => RetryRace::UserCancelled,
        joined = &mut handle => RetryRace::Completed(joined),
        _ = tokio::time::sleep(budget) => RetryRace::TimedOut,
    };

    let user_cancelled = match race {
        RetryRace::Completed(Ok(value)) if !parent_cancellation.is_cancelled() => {
            return RetryOutcome::Completed(value)
        }
        RetryRace::Completed(Err(_)) if !parent_cancellation.is_cancelled() => {
            return RetryOutcome::JoinFailed
        }
        RetryRace::Completed(_) | RetryRace::UserCancelled => true,
        RetryRace::TimedOut => false,
    };

    if user_cancelled {
        retry_cancellation.cancel();
    } else {
        retry_cancellation.time_out();
    }
    abort_gpu_sidecar_for_retry(app, &retry_cancellation);

    if tokio::time::timeout(REROUTE_CANCEL_GRACE, &mut handle)
        .await
        .is_err()
    {
        tokio::spawn(async move {
            let _ = handle.await;
        });
    }

    if user_cancelled || parent_cancellation.is_cancelled() {
        RetryOutcome::UserCancelled
    } else {
        RetryOutcome::TimedOut
    }
}

/// Supervise a retry outside the caller's task. Cancel paths may abort the
/// caller itself; ownership here means the retry is still cancelled, given its
/// cooperative grace and joined/reaped instead of silently detached.
fn spawn_supervised_retry<T: Send + 'static>(
    handle: tokio::task::JoinHandle<T>,
    parent_cancellation: crate::transcription::request::CancellationToken,
    retry_cancellation: crate::transcription::request::CancellationToken,
    budget: Duration,
    app: Option<AppHandle>,
) -> tokio::sync::oneshot::Receiver<RetryOutcome<T>> {
    let (outcome_tx, outcome_rx) = tokio::sync::oneshot::channel();
    tokio::spawn(async move {
        let outcome = supervise_retry(
            handle,
            parent_cancellation,
            retry_cancellation,
            budget,
            app.as_ref(),
        )
        .await;
        let _ = outcome_tx.send(outcome);
    });
    outcome_rx
}

fn cancelled_failure() -> TranscriptionFailure {
    super::desktop_failure_from_transcription_error(
        crate::transcription::error::TranscriptionError::new(
            crate::transcription::error::TranscriptionErrorCode::Cancelled,
            crate::transcription::TranscriptionSource::DesktopRecording,
            "Transcription cancelled",
        ),
    )
}

fn finish_reroute(
    primary_result: TranscriptionResult,
    outcome: RetryOutcome<
        Result<TranscriptionResult, crate::transcription::error::TranscriptionError>,
    >,
    reason: crate::recognition::router_v2::RerouteReason,
) -> Result<TranscriptionResult, TranscriptionFailure> {
    match outcome {
        RetryOutcome::UserCancelled => Err(cancelled_failure()),
        RetryOutcome::TimedOut => {
            log::info!("router_v2_active=keep reason=target_bounded");
            Ok(primary_result)
        }
        RetryOutcome::JoinFailed | RetryOutcome::Completed(Err(_)) => {
            log::info!("router_v2_active=keep reason=target_failed");
            Ok(primary_result)
        }
        RetryOutcome::Completed(Ok(result))
            if !super::is_non_speech_transcript(&result.raw_text) =>
        {
            log::info!("router_v2_active=rerouted reason={}", reason.code());
            Ok(result)
        }
        RetryOutcome::Completed(Ok(_)) => {
            log::info!("router_v2_active=keep reason=empty_target");
            Ok(primary_result)
        }
    }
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
    if spoken_strings.len() <= 1 {
        return Ok(primary_result);
    }
    let primary_cloud_model = active_cloud_model(app, primary_engine);
    if engine_covers_all(
        primary_engine.engine_name(),
        primary_engine.model_name(),
        primary_cloud_model.as_deref(),
        &spoken_strings,
    ) {
        return Ok(primary_result);
    }

    let origin = Origin::for_take(generation);
    let bound = bound_compute(&origin);
    let cloud_allowed = matches!(origin, Origin::Cloud(_));
    let cloud_ids = origin_cloud_key(&origin, app)
        .into_iter()
        .collect::<Vec<_>>();
    let cloud_keys = cloud_ids.iter().map(String::as_str).collect::<Vec<_>>();
    let cloud_model_entries = configured_cloud_models(app, &cloud_ids);
    let cloud_model_refs = cloud_model_entries
        .iter()
        .map(|(provider, model)| (provider.as_str(), model.as_str()))
        .collect::<Vec<_>>();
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
        cloud_models: &cloud_model_refs,
        cloud_allowed,
    };
    let primary_choice =
        PlannedEngine::runtime(primary_engine.engine_name(), primary_engine.model_name());
    let plan = filter_plan_for_bound(
        plan_multilingual_for_primary(&facts, primary_choice),
        bound,
        cloud_allowed,
        &origin,
    );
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
    if app_state.is_take_cancelled(generation) {
        return Err(cancelled_failure());
    }
    if crate::recording::take::abandoned(generation) {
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
        &config.spoken_languages,
        generation,
    ) {
        Ok(request) => request,
        Err(_) => {
            log::info!("router_v2_active=keep reason=request_unavailable");
            return Ok(primary_result);
        }
    };

    let elapsed = stop_requested.elapsed();
    let Some(budget) = retry_budget(elapsed) else {
        log::info!("router_v2_active=skip reason=stop_budget");
        return Ok(primary_result);
    };

    log::info!(
        "router_v2_active=attempt reason={} target_engine={} target_model={}",
        reason.code(),
        target.engine,
        target.model
    );
    // The retry gets its own token so its deadline never poisons the completed
    // primary take. Parent cancellation is observed immediately and forwarded
    // to that child token, preserving the same atomic owner identity used by
    // the Windows GPU sidecar's proactive abort path.
    let parent_cancellation = app_state.cancellation_for(generation);
    let reroute_cancellation = crate::transcription::request::CancellationToken::new();
    request.cancellation = reroute_cancellation.clone();
    let retry_app = app.clone();
    let handle = tokio::spawn(async move { transcribe_with_app(&retry_app, request).await });
    let supervised = spawn_supervised_retry(
        handle,
        parent_cancellation.clone(),
        reroute_cancellation,
        budget,
        Some(app.clone()),
    );
    let outcome = supervised.await.unwrap_or(RetryOutcome::JoinFailed);
    if parent_cancellation.is_cancelled() {
        return Err(cancelled_failure());
    }
    if crate::recording::take::abandoned(generation) {
        return Ok(primary_result);
    }
    finish_reroute(primary_result, outcome, reason)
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

    #[test]
    fn disallowed_alternates_are_filtered_before_target_selection() {
        let local = PlannedEngine::runtime("whisper", "large-v3-turbo");
        let cloud = PlannedEngine::runtime("soniox", "stt-async-v6");
        let plan = MultiLanguagePlan::PrimaryWithAlternates {
            primary: PlannedEngine::runtime("parakeet", "parakeet-tdt-0.6b-v2"),
            alternates: vec![cloud, local.clone()],
            spoken: vec!["en".into(), "de".into()],
        };
        let MultiLanguagePlan::PrimaryWithAlternates { alternates, .. } =
            filter_plan_for_bound(plan, ComputeTarget::Local, false, &Origin::Local)
        else {
            panic!("plan shape changed")
        };
        assert_eq!(alternates, vec![local]);
    }

    #[test]
    fn cloud_alternates_keep_their_exact_provider_binding() {
        let soniox = PlannedEngine::runtime("soniox", "stt-async-v6");
        let deepgram = PlannedEngine::runtime("deepgram", "nova-3");
        let plan = MultiLanguagePlan::PrimaryWithAlternates {
            primary: deepgram.clone(),
            alternates: vec![soniox, deepgram.clone()],
            spoken: vec!["en".into(), "bn".into()],
        };
        let origin = Origin::Cloud("deepgram".into());
        let MultiLanguagePlan::PrimaryWithAlternates { alternates, .. } =
            filter_plan_for_bound(plan, ComputeTarget::Cloud, true, &origin)
        else {
            panic!("plan shape changed")
        };
        assert_eq!(alternates, vec![deepgram]);
    }

    fn test_result(engine: &str, model: &str, language: &str, text: &str) -> TranscriptionResult {
        let job = TranscriptionJob::from_legacy_settings(
            crate::transcription::TranscriptionSource::DesktopRecording,
            engine,
            model,
            Some(language.to_owned()),
            false,
        );
        TranscriptionResult::new(&job, text)
    }

    #[test]
    fn retry_budget_is_capped_and_bounded_by_stop_headroom() {
        let fresh = retry_budget(Duration::ZERO).unwrap();
        assert_eq!(fresh, Duration::from_secs(3));
        assert!(fresh <= REROUTE_RETRY_BUDGET);

        let elapsed = crate::audio::recorder::STOP_JOIN_TIMEOUT - Duration::from_secs(2);
        let bounded = retry_budget(elapsed).unwrap();
        assert_eq!(bounded, Duration::from_millis(1_750));
        assert!(bounded + REROUTE_CANCEL_GRACE <= Duration::from_secs(2));

        let nearly_exhausted =
            crate::audio::recorder::STOP_JOIN_TIMEOUT - Duration::from_millis(100);
        assert_eq!(retry_budget(nearly_exhausted), None);
        assert_eq!(
            retry_budget(crate::audio::recorder::STOP_JOIN_TIMEOUT),
            None
        );
    }

    #[tokio::test]
    async fn user_cancel_mid_retry_is_user_cancelled_and_forwards_child_token() {
        let parent = crate::transcription::request::CancellationToken::new();
        let retry = crate::transcription::request::CancellationToken::new();
        let worker_token = retry.clone();
        let handle = tokio::spawn(async move {
            while !worker_token.is_cancelled() {
                tokio::time::sleep(Duration::from_millis(2)).await;
            }
        });
        let cancelling = parent.clone();
        tokio::spawn(async move {
            tokio::time::sleep(Duration::from_millis(10)).await;
            cancelling.cancel();
        });
        let outcome =
            supervise_retry(handle, parent, retry.clone(), Duration::from_secs(5), None).await;
        assert!(matches!(outcome, RetryOutcome::UserCancelled));
        assert_eq!(
            retry.cause(),
            Some(crate::transcription::request::CancelCause::UserDiscard)
        );
    }

    #[tokio::test]
    async fn supervised_retry_is_cancelled_and_reaped_after_the_caller_is_dropped() {
        let parent = crate::transcription::request::CancellationToken::new();
        let retry = crate::transcription::request::CancellationToken::new();
        let worker_token = retry.clone();
        let (finished_tx, finished_rx) = tokio::sync::oneshot::channel();
        let handle = tokio::spawn(async move {
            while !worker_token.is_cancelled() {
                tokio::time::sleep(Duration::from_millis(2)).await;
            }
            let _ = finished_tx.send(());
        });
        let supervised = spawn_supervised_retry(
            handle,
            parent.clone(),
            retry.clone(),
            Duration::from_secs(5),
            None,
        );
        drop(supervised);

        parent.cancel();
        tokio::time::timeout(Duration::from_millis(500), finished_rx)
            .await
            .expect("independent supervision must cancel and reap the retry")
            .expect("retry worker must finish cooperatively");
        assert_eq!(
            retry.cause(),
            Some(crate::transcription::request::CancelCause::UserDiscard)
        );
    }

    #[tokio::test]
    async fn retry_deadline_is_timeout_not_user_cancellation() {
        let parent = crate::transcription::request::CancellationToken::new();
        let retry = crate::transcription::request::CancellationToken::new();
        let worker_token = retry.clone();
        let handle = tokio::spawn(async move {
            while !worker_token.is_cancelled() {
                tokio::time::sleep(Duration::from_millis(2)).await;
            }
        });
        let outcome = supervise_retry(
            handle,
            parent.clone(),
            retry.clone(),
            Duration::from_millis(20),
            None,
        )
        .await;
        assert!(matches!(outcome, RetryOutcome::TimedOut));
        assert!(!parent.is_cancelled());
        assert_eq!(
            retry.cause(),
            Some(crate::transcription::request::CancelCause::EngineTimeout)
        );
    }

    #[test]
    fn user_cancel_mid_retry_returns_cancelled_error_not_primary() {
        let primary = test_result("parakeet", "parakeet-tdt-0.6b-v2", "en", "primary text");
        let outcome = RetryOutcome::<
            Result<TranscriptionResult, crate::transcription::error::TranscriptionError>,
        >::UserCancelled;
        let failure = finish_reroute(
            primary,
            outcome,
            crate::recognition::router_v2::RerouteReason::LanguageMismatch,
        )
        .expect_err("a user-cancelled retry must cancel the take");
        match failure {
            TranscriptionFailure::Local { message, code } => {
                assert!(message.contains("cancelled") || message.contains("Cancelled"));
                assert_eq!(
                    code,
                    Some(crate::transcription::error::TranscriptionErrorCode::Cancelled)
                );
            }
            other => panic!("expected local cancellation, got {other:?}"),
        }
    }

    #[test]
    fn retry_timeout_returns_the_completed_primary_cleanly() {
        let primary = test_result("parakeet", "parakeet-tdt-0.6b-v2", "en", "primary text");
        let outcome = RetryOutcome::<
            Result<TranscriptionResult, crate::transcription::error::TranscriptionError>,
        >::TimedOut;
        let kept = finish_reroute(
            primary,
            outcome,
            crate::recognition::router_v2::RerouteReason::LanguageMismatch,
        )
        .expect("retry timeout keeps the primary");
        assert_eq!(kept.raw_text, "primary text");
        assert_eq!(kept.engine, "parakeet");
    }

    #[test]
    fn non_speech_markers_from_retry_preserve_the_primary() {
        for marker in ["[BLANK_AUDIO]", "(silence)", "[inaudible]", "(music)"] {
            let primary = test_result("parakeet", "parakeet-tdt-0.6b-v2", "en", "primary text");
            let target = test_result("whisper", "large-v3-turbo", "de", marker);
            let kept = finish_reroute(
                primary,
                RetryOutcome::Completed(Ok(target)),
                crate::recognition::router_v2::RerouteReason::LanguageMismatch,
            )
            .expect("non-speech retry output keeps the primary");
            assert_eq!(kept.raw_text, "primary text");
            assert_eq!(kept.engine, "parakeet");
        }
    }

    #[test]
    fn successful_retry_returns_effective_engine_model_and_language() {
        let primary = test_result("parakeet", "parakeet-tdt-0.6b-v2", "en", "primary text");
        let target = test_result("whisper", "large-v3-turbo", "de", "rerouted text");
        let accepted = finish_reroute(
            primary,
            RetryOutcome::Completed(Ok(target)),
            crate::recognition::router_v2::RerouteReason::LanguageMismatch,
        )
        .expect("valid retry output is accepted");
        assert_eq!(accepted.raw_text, "rerouted text");
        assert_eq!(accepted.engine, "whisper");
        assert_eq!(accepted.model, "large-v3-turbo");
        assert_eq!(accepted.spoken_language.as_deref(), Some("de"));
    }
}
