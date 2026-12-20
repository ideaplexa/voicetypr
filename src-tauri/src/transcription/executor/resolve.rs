use tauri::AppHandle;

use crate::provider_capabilities::ProviderEngine;
use crate::transcription::engines::{resolve_engine_for_model, ActiveEngineSelection};
use crate::transcription::error::{
    from_local_engine_string, TranscriptionError, TranscriptionErrorCode,
};
use crate::transcription::request::{
    CleanupPolicy, EngineSelection, TranscriptionAudio, TranscriptionRequest,
};
use crate::transcription::{TranscriptionJob, TranscriptionResult, TranscriptionSource};

use super::policy::run_with_policy;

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

pub(super) fn deferred_executor_route_error(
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

/// Whether a caller-provided input file should be removed after the attempt.
pub(super) fn should_delete_input(policy: &CleanupPolicy, success: bool, retryable: bool) -> bool {
    match policy {
        CleanupPolicy::CallerOwns => false,
        CleanupPolicy::DeleteAfterAttempt => true,
        CleanupPolicy::PreserveOnRetryableFailure => success || !retryable,
    }
}
