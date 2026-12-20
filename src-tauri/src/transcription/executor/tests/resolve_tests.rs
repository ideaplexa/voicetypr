use super::deferred_executor_route_error;
use crate::provider_capabilities::ProviderEngine;
use crate::transcription::error::TranscriptionErrorCode;
use crate::transcription::request::EngineSelection;
use crate::transcription::TranscriptionSource;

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
