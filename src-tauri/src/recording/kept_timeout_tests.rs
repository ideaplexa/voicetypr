//! A take whose local engine timed out: what the user is offered afterwards.
use super::*;
use crate::commands::audio::{
    build_failed_transcription_row, desktop_failure_from_transcription_error,
};
use crate::transcription::error::{TranscriptionError, TranscriptionErrorCode};

#[test]
fn a_timed_out_take_is_kept_and_offered_for_retry_on_home_the_pill_and_history() {
    let failure = desktop_failure_from_transcription_error(TranscriptionError::new(
        TranscriptionErrorCode::Timeout,
        crate::transcription::TranscriptionSource::DesktopRecording,
        "Transcription timed out",
    ));
    let whisper = crate::transcription::engines::ActiveEngineSelection::Whisper {
        model_name: "base".into(),
        model_path: std::path::PathBuf::new(),
    };
    let kind = crate::recording::island::recovery_for_failure(&failure, &whisper)
        .expect("a timed-out take keeps its recording");
    assert_eq!(kind, RecoveryKind::EngineTimedOut);

    // The kept clip: the same store Home lists and the pill card is published from.
    let data = tempfile::tempdir().unwrap();
    let take = data.path().join("take.wav");
    super::availability_tests::writer(&take).finalize().unwrap();
    let mut store = Store::default();
    let recovery = store
        .retain(&data.path().join("recovery"), &take, 7, kind)
        .unwrap();
    assert!(
        recovery.retry_ready,
        "Retry is offered at once, not after a wait"
    );
    let live = store.live_recoveries(Instant::now());
    assert_eq!(live.len(), 1);
    assert_eq!(live[0]["kind"], "engine_timed_out");
    assert_eq!(live[0]["generation"], 7);
    assert!(live[0]["expires_in_ms"].as_u64().unwrap() > 0);

    // The card is the take's message; no second failure note contradicts it.
    assert_eq!(
        crate::recording::island::local_failure_note(true, false),
        None
    );

    // With recordings kept, History also gets a failed row with Retry.
    let row = build_failed_transcription_row(&failure, "base", "recordings/take.wav");
    assert_eq!(row["status"], "failed");
    assert_eq!(row["error_detail"], "Transcription timed out");
    assert_eq!(row["can_retry_from_history"], true);
}
