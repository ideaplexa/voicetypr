use std::path::PathBuf;
use std::time::{Duration, Instant};

use tauri::AppHandle;

use crate::transcription::engine_priority::{self, EngineUse, ENGINE};
use crate::transcription::engines::ActiveEngineSelection;
use crate::transcription::error::{TranscriptionError, TranscriptionErrorCode};
use crate::transcription::input::PreparedInput;
use crate::transcription::request::{CancellationToken, QueueWait, TranscriptionRequest};
use crate::transcription::upload_windows;
use crate::transcription::{TranscriptionJob, TranscriptionResult, TranscriptionSource};

use super::policy::cancelled;
use super::route::route_once;

/// Runs a local engine with its priority lock held: one turn for a dictation
/// or any other single run, one turn per window for an upload from the
/// Transcribe-a-file dialog, so a dictation can go between windows.
pub(super) async fn route_local(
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
        let long_tdt = cfg!(target_os = "macos")
            && matches!(active, ActiveEngineSelection::Parakeet { model_name } if crate::parakeet::models::is_v3_family(model_name));
        tokio::task::spawn_blocking(move || upload_windows::Windows::open_for(&path, long_tdt))
            .await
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
pub(super) async fn decode_windows<F, Fut>(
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
