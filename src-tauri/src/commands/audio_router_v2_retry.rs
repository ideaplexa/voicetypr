use super::super::*;

/// Retry attempt cap. It is deliberately much smaller than the whole stop join
/// timeout; the cooperative-cancellation grace is reserved separately when the
/// remaining stop headroom is converted into an attempt budget.
pub(super) const REROUTE_RETRY_BUDGET: Duration = Duration::from_secs(3);
pub(super) const REROUTE_CANCEL_GRACE: Duration = Duration::from_millis(250);
const REROUTE_MIN_ATTEMPT: Duration = Duration::from_millis(250);

pub(super) fn retry_budget(elapsed: Duration) -> Option<Duration> {
    let remaining = crate::audio::recorder::STOP_JOIN_TIMEOUT.checked_sub(elapsed)?;
    let attempt = remaining
        .saturating_sub(REROUTE_CANCEL_GRACE)
        .min(REROUTE_RETRY_BUDGET);
    (attempt >= REROUTE_MIN_ATTEMPT).then_some(attempt)
}

pub(super) enum RetryOutcome<T> {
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
pub(super) async fn supervise_retry<T: Send + 'static>(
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
pub(super) fn spawn_supervised_retry<T: Send + 'static>(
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

pub(super) fn cancelled_failure() -> TranscriptionFailure {
    desktop_failure_from_transcription_error(crate::transcription::error::TranscriptionError::new(
        crate::transcription::error::TranscriptionErrorCode::Cancelled,
        crate::transcription::TranscriptionSource::DesktopRecording,
        "Transcription cancelled",
    ))
}

pub(super) fn finish_reroute(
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
        RetryOutcome::Completed(Ok(result)) if !is_non_speech_transcript(&result.raw_text) => {
            log::info!("router_v2_active=rerouted reason={}", reason.code());
            Ok(result)
        }
        RetryOutcome::Completed(Ok(_)) => {
            log::info!("router_v2_active=keep reason=empty_target");
            Ok(primary_result)
        }
    }
}
