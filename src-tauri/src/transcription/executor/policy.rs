use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::Duration;

use tauri::AppHandle;
#[cfg(target_os = "windows")]
use tauri::Manager;

use crate::transcription::engine_clock::{EngineClock, FileTranscriptionMark};
use crate::transcription::engines::{transcription_watchdog_budget, ActiveEngineSelection};
use crate::transcription::error::{TranscriptionError, TranscriptionErrorCode};
use crate::transcription::input::PreparedInput;
use crate::transcription::request::{
    CancellationToken, QueueWait, TimeoutPolicy, TranscriptionRequest,
};
use crate::transcription::{TranscriptionJob, TranscriptionResult, TranscriptionSource};

use super::local::route_local;
use super::route::route_once;
use super::{ENGINE_WAIT_CUE_AFTER, LOCAL_ENGINE_TIMEOUT_GRACE};

/// Run one engine attempt under the request's [`TimeoutPolicy`], carrying the
/// desktop hot-path behaviors plan 015 enforces: a single normalization for local
/// engines, an interactive watchdog that sets the shared cancellation flag on
/// deadline (NEVER aborting the blocking decode), Whisper retry, and a network
/// timeout for cloud.
pub(super) async fn run_with_policy(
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
            let result = if matches!(
                active,
                ActiveEngineSelection::TinyAsr | ActiveEngineSelection::Whisper { .. }
            ) {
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
pub(super) fn wav_duration_ms(path: &Path) -> Option<u64> {
    let reader = hound::WavReader::open(path).ok()?;
    let spec = reader.spec();
    if spec.sample_rate == 0 || spec.channels == 0 {
        return None;
    }
    let frames = reader.duration() as u64;
    Some(
        frames
            .saturating_mul(1000)
            .saturating_add(spec.sample_rate as u64 - 1)
            / spec.sample_rate as u64,
    )
}

/// Runs `work` to the end. Once it has run for `after`, checks `is_slow` every second
/// and calls `on_slow` the first time it holds.
pub(super) async fn tell_if_slow<T>(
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
pub(super) fn preparation_allowance(
    active: &ActiveEngineSelection,
    policy: &TimeoutPolicy,
) -> Duration {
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
pub(super) struct AbortOnDrop(pub(super) tokio::task::JoinHandle<()>);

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

pub(super) async fn run_local_engine_with_hard_timeout<Fut>(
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

/// When the watchdog fired, every outcome is untrusted: cancellation has been
/// requested and the Windows GPU sidecar may have been aborted. Surface timeout.
pub(super) fn remap_timed_out(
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

pub(super) fn cancelled(source: TranscriptionSource) -> TranscriptionError {
    TranscriptionError::new(
        TranscriptionErrorCode::Cancelled,
        source,
        "Transcription cancelled",
    )
}
