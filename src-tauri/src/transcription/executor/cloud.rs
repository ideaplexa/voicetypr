use crate::provider_capabilities::ProviderEngine;
use crate::transcription::error::{TranscriptionError, TranscriptionErrorCode};
use crate::transcription::{TranscriptionJob, TranscriptionResult, TranscriptionSource};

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

/// Keep model resolution and provider dispatch at one testable boundary.
pub(crate) fn execute_cloud_attempt<T>(
    provider: crate::cloud_stt::CloudProvider,
    requested: &str,
    selected: impl FnOnce() -> &'static str,
    execute: impl FnOnce(&'static str) -> T,
) -> T {
    execute(provider.execution_model_id(requested, selected))
}

pub(crate) fn cloud_transcription_result(
    job: &TranscriptionJob,
    transcript: crate::cloud_stt::CloudTranscript,
) -> TranscriptionResult {
    let mut result = TranscriptionResult::new(job, transcript.text);
    result.whisper_style_hint_sent = transcript.whisper_style_hint_sent;
    result.gemini_smart_cleanup = transcript.gemini_smart_cleanup;
    result
}
