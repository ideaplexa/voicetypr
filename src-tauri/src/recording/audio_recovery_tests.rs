//! Contract tests for the audio hooks; kept outside the large command module.
use super::TranscriptionFailure;
use crate::cloud_stt::CloudProvider;
use crate::transcription::error::TranscriptionErrorCode;
#[test]
fn translation_failure_delivers_original_and_saves_once() {
    let job = super::build_transcription_job(
        crate::transcription::TranscriptionSource::DesktopRecording,
        "whisper",
        "tiny",
        Some("en".into()),
        false,
    );
    let result = crate::transcription::TranscriptionResult::new(&job, "Keep all my words");
    let plan = super::plan_translation_failure(&result, "es");
    assert_eq!(plan.final_text, result.raw_text);
    assert!(plan.should_deliver);
    assert_eq!(plan.save_history_entries, 1);
    assert_eq!(plan.writing_metadata.unwrap()["translation_failed"], true);
}
#[test]
fn failures_map_to_content_free_recovery_kinds() {
    use crate::recording::island::RecoveryKind;
    let cloud = super::ActiveEngineSelection::Cloud {
        provider: CloudProvider::Soniox,
        model_name: "soniox".into(),
    };
    for (code, expected) in [
        (
            TranscriptionErrorCode::TransportFailed,
            Some(RecoveryKind::NetworkOffline),
        ),
        (
            TranscriptionErrorCode::ModelUnavailable,
            Some(RecoveryKind::ModelMissing),
        ),
        (
            TranscriptionErrorCode::Timeout,
            Some(RecoveryKind::CloudFailed),
        ),
        (TranscriptionErrorCode::Cancelled, None),
    ] {
        let failure = TranscriptionFailure::Local {
            message: "private detail must not escape".into(),
            code: Some(code),
        };
        assert_eq!(
            crate::recording::island::recovery_for_failure(&failure, &cloud),
            expected
        );
    }
    assert_eq!(
        crate::recording::island::recovery_for_failure(
            &TranscriptionFailure::local("too short".into()),
            &cloud
        ),
        Some(RecoveryKind::NoSpeech)
    );
}
#[test]
fn a_local_engine_timeout_or_failure_is_kept_for_a_retry_on_the_same_model() {
    use crate::recording::island::{recovery_for_failure, RecoveryKind};
    let timeout = super::desktop_failure_from_transcription_error(
        crate::transcription::error::TranscriptionError::new(
            TranscriptionErrorCode::Timeout,
            crate::transcription::TranscriptionSource::DesktopRecording,
            "Transcription timed out",
        ),
    );
    let failed = TranscriptionFailure::Local {
        message: "private detail must not escape".into(),
        code: Some(TranscriptionErrorCode::EngineFailed),
    };
    for local in [
        super::ActiveEngineSelection::Whisper {
            model_name: "base".into(),
            model_path: std::path::PathBuf::new(),
        },
        super::ActiveEngineSelection::Parakeet {
            model_name: "parakeet-tdt-0.6b-v3".into(),
        },
    ] {
        assert_eq!(
            recovery_for_failure(&timeout, &local),
            Some(RecoveryKind::EngineTimedOut)
        );
        assert_eq!(
            recovery_for_failure(&failed, &local),
            Some(RecoveryKind::EngineFailed)
        );
        assert_eq!(
            recovery_for_failure(&TranscriptionFailure::local("crashed".into()), &local),
            Some(RecoveryKind::EngineFailed)
        );
    }
}
#[test]
fn a_kept_recording_card_is_the_only_failure_message() {
    use crate::recording::island::{local_failure_note, RecoveryKind};
    assert!(RecoveryKind::EngineTimedOut.offers_same_model_retry());
    assert!(RecoveryKind::EngineFailed.offers_same_model_retry());
    assert!(!RecoveryKind::CloudFailed.offers_same_model_retry());
    assert_eq!(local_failure_note(true, true), None);
    assert_eq!(local_failure_note(true, false), None);
    assert_eq!(
        local_failure_note(false, true),
        Some(crate::outcome::TranscribeFailed {
            retry_from_history: true
        })
    );
    assert_eq!(
        local_failure_note(false, false),
        Some(crate::outcome::TranscribeFailed {
            retry_from_history: false
        })
    );
}
