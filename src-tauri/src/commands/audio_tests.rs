use super::lifecycle::{should_hide_pill_when_idle, start_continuation_is_stale};
use super::outcomes::ai_failure_payload;
use super::{
    ai_failure_category, ai_failure_notice, begin_recording_generation,
    build_failed_transcription_row, build_remote_transcription_result, build_transcription_job,
    build_translation_failed_history_metadata, build_writing_history_metadata,
    classify_polish_outcome, consume_pending_stop_after_start, decide_start_readiness,
    emit_recording_too_short_feedback, finalize_in_flight_audio, is_ai_auth_error,
    is_non_speech_transcript, parakeet_preview_sink_eligible, parakeet_stream_engine_for_model,
    persist_if_current, plan_desktop_writing_success, queue_stop_during_start,
    recording_generation_is_stale, recording_license_state, recording_started_cue_eligible,
    set_in_flight_transcription_audio, silence_event_runs_in_state, silence_timeout_disposition,
    stop_should_reset_to_idle, sync_retranscription_failure_metadata,
    take_in_flight_transcription_audio, transcript_ready_cue_eligible, RecordingConfig,
    RecordingLicenseState, SilenceDetectorEvent, SilenceTimeoutDisposition, StartReadinessDecision,
    StopInFlightGuard, TranscriptionFailure, TranscriptionStatus,
};
use crate::audio::recorder::RecordingReadiness;
use crate::cloud_stt::CloudProvider;
use crate::commands::license::{CachedLicense, RuntimeLicenseCache};
use crate::commands::normalized_audio::NormalizedTempFile;
use crate::license::{LicenseState, LicenseStatus};
use crate::remote::client::{
    calculate_timeout_ms, RemoteClientError, RemoteEndpoint, TranscriptionSource,
};
use crate::transcription::error::TranscriptionErrorCode;
use crate::transcription::executor::ensure_cloud_task_supported;
use crate::{AppState, RecordingState};
use reqwest::StatusCode;
use std::fs;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use tauri::{Listener, Manager};

fn cached_license(status: LicenseState) -> CachedLicense {
    CachedLicense::new(LicenseStatus {
        status,
        trial_days_left: None,
        license_type: None,
        expires_at: Some((chrono::Utc::now() + chrono::Duration::days(3)).to_rfc3339()),
        verification_state: None,
        verification_expires_at: None,
    })
}

/// A take that owns a saved copy, awaits the kept-audio handoff, then
/// records History and disarms the copy, as the transcription task does.
async fn take_with_saved_copy(
    dir: std::path::PathBuf,
    handoff: tokio::sync::oneshot::Receiver<()>,
    history: Arc<Mutex<Vec<String>>>,
) {
    let filename = "take.wav".to_string();
    let mut saved_copy = super::UnrecordedCopy::in_dir(dir, Some(filename.clone()));
    let _ = handoff.await;
    history.lock().unwrap().push(filename);
    saved_copy.recorded();
}

#[tokio::test]
async fn an_abort_inside_the_handoff_leaves_no_saved_copy_and_no_history() {
    let dir = tempfile::tempdir().unwrap();
    fs::write(dir.path().join("take.wav"), b"audio").unwrap();
    let history = Arc::new(Mutex::new(Vec::new()));
    let (_handoff_done, handoff) = tokio::sync::oneshot::channel();
    let task = tokio::spawn(take_with_saved_copy(
        dir.path().to_path_buf(),
        handoff,
        history.clone(),
    ));
    tokio::task::yield_now().await;

    // Cancel aborts the transcription task while it waits in the handoff.
    task.abort();
    assert!(task.await.unwrap_err().is_cancelled());

    assert!(!dir.path().join("take.wav").exists());
    assert!(history.lock().unwrap().is_empty());
}

#[tokio::test]
async fn a_completed_handoff_keeps_the_saved_copy_and_its_history_row() {
    let dir = tempfile::tempdir().unwrap();
    fs::write(dir.path().join("take.wav"), b"audio").unwrap();
    let history = Arc::new(Mutex::new(Vec::new()));
    let (handoff_done, handoff) = tokio::sync::oneshot::channel();
    let task = tokio::spawn(take_with_saved_copy(
        dir.path().to_path_buf(),
        handoff,
        history.clone(),
    ));
    handoff_done.send(()).unwrap();
    task.await.unwrap();

    assert!(dir.path().join("take.wav").exists());
    assert_eq!(*history.lock().unwrap(), vec!["take.wav".to_string()]);
}

fn history_store(
    data_dir: &std::path::Path,
) -> (
    tauri::App<tauri::test::MockRuntime>,
    std::sync::Arc<tauri_plugin_store::Store<tauri::test::MockRuntime>>,
) {
    use tauri_plugin_store::StoreExt;
    let mut context = tauri::test::mock_context(tauri::test::noop_assets());
    context.config_mut().identifier = data_dir.to_str().unwrap().into();
    let app = tauri::test::mock_builder()
        .plugin(tauri_plugin_store::Builder::default().build())
        .build(context)
        .unwrap();
    let store = app.store("transcriptions.json").unwrap();
    (app, store)
}

#[test]
fn a_committed_history_row_takes_its_copy_in_the_same_step() {
    let root = tempfile::tempdir().unwrap();
    let (_app, store) = history_store(root.path());
    let mut taken = false;

    super::commit_history_row(
        &store,
        "t1",
        serde_json::json!({"recording_file": "take.wav"}),
        || taken = true,
    )
    .unwrap();

    assert!(taken);
    assert_eq!(store.get("t1").unwrap()["recording_file"], "take.wav");
}

#[test]
fn a_history_row_that_fails_to_save_is_taken_back_and_keeps_no_copy() {
    let root = tempfile::tempdir().unwrap();
    let blocker = root.path().join("not-a-dir");
    fs::write(&blocker, b"").unwrap();
    let (_app, store) = history_store(&blocker.join("data"));
    let mut taken = false;

    let saved = super::commit_history_row(
        &store,
        "t1",
        serde_json::json!({"recording_file": "take.wav"}),
        || taken = true,
    );

    assert!(saved.is_err());
    assert!(!taken, "the copy stays owned by the take, which deletes it");
    assert!(store.get("t1").is_none(), "no row names the deleted copy");
}

#[test]
fn an_unrecorded_copy_is_deleted_and_a_recorded_one_is_kept() {
    let dir = tempfile::tempdir().unwrap();
    for name in ["skipped.wav", "recorded.wav"] {
        fs::write(dir.path().join(name), b"audio").unwrap();
    }
    drop(super::UnrecordedCopy::in_dir(
        dir.path().to_path_buf(),
        Some("skipped.wav".into()),
    ));
    let mut recorded =
        super::UnrecordedCopy::in_dir(dir.path().to_path_buf(), Some("recorded.wav".into()));
    recorded.recorded();
    drop(recorded);
    drop(super::UnrecordedCopy::in_dir(
        dir.path().to_path_buf(),
        None,
    ));

    assert!(!dir.path().join("skipped.wav").exists());
    assert!(dir.path().join("recorded.wav").exists());
}

#[test]
fn recording_started_cue_requires_current_recording_without_pending_stop() {
    assert!(recording_started_cue_eligible(
        false,
        RecordingState::Recording,
        false
    ));
    assert!(!recording_started_cue_eligible(
        true,
        RecordingState::Recording,
        false
    ));
    assert!(!recording_started_cue_eligible(
        false,
        RecordingState::Stopping,
        false
    ));
    assert!(!recording_started_cue_eligible(
        false,
        RecordingState::Recording,
        true
    ));
}

#[test]
fn stale_generation_after_pill_await_aborts_start_continuation() {
    assert!(!start_continuation_is_stale(7, 7));
    assert!(start_continuation_is_stale(7, 8));
}

#[test]
fn recording_readiness_orders_state_and_cue() {
    assert_eq!(
        decide_start_readiness(
            Some(RecordingReadiness::Ready { first_audio_ms: 42 }),
            false
        ),
        StartReadinessDecision::Ready(42)
    );
    assert_eq!(
        decide_start_readiness(
            Some(RecordingReadiness::Failed("device failed".into())),
            false
        ),
        StartReadinessDecision::Failed("device failed".into())
    );
    assert_eq!(
        decide_start_readiness(None, false),
        StartReadinessDecision::TimedOut
    );
}

#[test]
fn stale_readiness_never_selects_cleanup_or_cue() {
    let _lifecycle_guard = crate::tests::RECORDING_LIFECYCLE_TEST_LOCK
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    let stale_generation = begin_recording_generation();
    begin_recording_generation();
    for readiness in [
        RecordingReadiness::Ready { first_audio_ms: 42 },
        RecordingReadiness::Failed("old recorder failed".into()),
    ] {
        assert_eq!(
            decide_start_readiness(
                Some(readiness),
                recording_generation_is_stale(stale_generation)
            ),
            StartReadinessDecision::Stale
        );
    }
}

#[test]
fn pending_stop_during_readiness_wait_is_consumed_once_without_cue() {
    let requested = std::sync::Mutex::new(None);
    let first_requested = std::time::Instant::now();
    assert!(!queue_stop_during_start(
        crate::RecordingState::Idle,
        &requested,
        7,
        first_requested,
        || crate::RecordingState::Idle,
    ));
    assert!(queue_stop_during_start(
        crate::RecordingState::Starting,
        &requested,
        7,
        first_requested,
        || crate::RecordingState::Starting,
    ));
    let first_stop = consume_pending_stop_after_start(&requested, 7);
    assert_eq!(first_stop, Some(first_requested));
    assert!(!recording_started_cue_eligible(
        first_stop.is_some(),
        RecordingState::Recording,
        false
    ));
    assert!(consume_pending_stop_after_start(&requested, 7).is_none());
    assert!(requested.lock().unwrap().is_none());
}

#[test]
fn queued_stop_keeps_first_request_timestamp() {
    let requested = std::sync::Mutex::new(None);
    let first = std::time::Instant::now();
    let second = first + std::time::Duration::from_millis(20);
    assert!(queue_stop_during_start(
        RecordingState::Starting,
        &requested,
        7,
        first,
        || RecordingState::Starting
    ));
    assert!(queue_stop_during_start(
        RecordingState::Starting,
        &requested,
        7,
        second,
        || RecordingState::Starting
    ));
    assert_eq!(consume_pending_stop_after_start(&requested, 7), Some(first));
}

#[test]
fn stop_reclaims_flag_when_start_consumed_before_stop_queued() {
    let requested = std::sync::Mutex::new(None);
    // Start transitions and consumes an empty flag after stop's first read.
    let initial_state = RecordingState::Starting;
    assert!(consume_pending_stop_after_start(&requested, 7).is_none());
    assert!(!queue_stop_during_start(
        initial_state,
        &requested,
        7,
        std::time::Instant::now(),
        || { RecordingState::Recording }
    ));
    assert!(requested.lock().unwrap().is_none());
}

#[test]
fn stop_returns_when_start_consumes_queued_flag() {
    let requested = std::sync::Mutex::new(None);
    let mut consumed = false;
    assert!(queue_stop_during_start(
        RecordingState::Starting,
        &requested,
        7,
        std::time::Instant::now(),
        || {
            // Start transitions, then consumes the flag before stop's reread.
            consumed = consume_pending_stop_after_start(&requested, 7).is_some();
            RecordingState::Recording
        },
    ));
    assert!(consumed);
    assert!(!recording_started_cue_eligible(
        consumed,
        RecordingState::Recording,
        false
    ));
    assert!(requested.lock().unwrap().is_none());
}

#[test]
fn a_stale_queued_stop_is_never_consumed_by_the_next_take() {
    let requested = std::sync::Mutex::new(None);
    // B published and cleared; A's late stop still saw Starting and queues.
    assert!(queue_stop_during_start(
        RecordingState::Starting,
        &requested,
        7,
        std::time::Instant::now(),
        || RecordingState::Starting,
    ));
    assert!(consume_pending_stop_after_start(&requested, 8).is_none());
    assert!(requested.lock().unwrap().is_none());

    // A's stop cannot replace B's own queued stop either.
    let b_stop = std::time::Instant::now();
    assert!(queue_stop_during_start(
        RecordingState::Starting,
        &requested,
        8,
        b_stop,
        || RecordingState::Starting,
    ));
    assert!(queue_stop_during_start(
        RecordingState::Starting,
        &requested,
        7,
        std::time::Instant::now(),
        || RecordingState::Recording,
    ));
    assert_eq!(
        consume_pending_stop_after_start(&requested, 8),
        Some(b_stop)
    );
}

#[test]
fn transcript_ready_cue_requires_successful_writing_and_delivery() {
    assert!(transcript_ready_cue_eligible(true, true));
    assert!(!transcript_ready_cue_eligible(false, true));
    assert!(!transcript_ready_cue_eligible(true, false));
    assert!(!transcript_ready_cue_eligible(false, false));
}

#[test]
fn polish_attempt_analytics_exclude_literal_preservation() {
    use crate::ai::prompts::EnhancementPreset;
    use crate::product_analytics::PolishOutcome;

    assert_eq!(
        classify_polish_outcome(true, false, false, EnhancementPreset::CleanDictation, false,),
        PolishOutcome::Skipped
    );
    assert_eq!(
        classify_polish_outcome(true, false, false, EnhancementPreset::CleanDictation, true,),
        PolishOutcome::Unchanged
    );
}

#[test]
fn remote_upload_transcription_request_uses_upload_timeout_policy() {
    let audio_path = std::path::Path::new("missing-remote-upload.wav");
    let audio_data = vec![0x12, 0x34, 0x56];

    let (request, timeout_ms) = super::lan::build_request(
        TranscriptionSource::Upload,
        audio_path,
        audio_data.clone(),
        None,
        None,
    );

    assert_eq!(request.audio_data, audio_data);
    assert_eq!(request.source, TranscriptionSource::Upload);
    assert_eq!(
        timeout_ms,
        calculate_timeout_ms(0, TranscriptionSource::Upload)
    );
}

#[test]
fn remote_clipboard_transcription_request_uses_upload_timeout_policy() {
    let audio_path = std::path::Path::new("missing-remote-clipboard.wav");
    let audio_data = vec![0x9a, 0xbc, 0xde];

    let (request, timeout_ms) = super::lan::build_request(
        TranscriptionSource::Upload,
        audio_path,
        audio_data.clone(),
        None,
        None,
    );

    assert_eq!(request.audio_data, audio_data);
    assert_eq!(request.source, TranscriptionSource::Upload);
    assert_eq!(
        timeout_ms,
        calculate_timeout_ms(0, TranscriptionSource::Upload)
    );
}

#[test]
fn remote_upload_transcription_request_includes_language_and_task() {
    let audio_path = std::path::Path::new("sample.wav");
    let audio_data = vec![1, 2, 3];
    let job = build_transcription_job(
        crate::transcription::TranscriptionSource::AudioFile,
        "whisper",
        "base",
        Some("es".to_string()),
        true,
    );

    let (request, _) = super::lan::build_request(
        TranscriptionSource::Upload,
        audio_path,
        audio_data,
        Some(&job),
        None,
    );

    assert_eq!(request.spoken_language.as_deref(), Some("es"));
    assert_eq!(
        request.transcription_task.as_deref(),
        Some("translate_to_english")
    );
}

#[test]
fn remote_upload_transcription_request_attaches_provided_context() {
    let audio_path = std::path::Path::new("sample.wav");

    let (with_context, _) = super::lan::build_request(
        TranscriptionSource::Upload,
        audio_path,
        vec![1, 2, 3],
        None,
        Some("Preferred spellings: Voicetypr.".to_string()),
    );
    assert_eq!(
        with_context.context.as_deref(),
        Some("Preferred spellings: Voicetypr.")
    );

    let (without_context, _) = super::lan::build_request(
        TranscriptionSource::Upload,
        audio_path,
        vec![1, 2, 3],
        None,
        None,
    );
    assert!(without_context.context.is_none());
}

#[test]
fn recording_too_short_feedback_emits_island_event_without_pill_window() {
    let app = tauri::test::mock_app();
    let short_events = Arc::new(Mutex::new(Vec::<serde_json::Value>::new()));
    let short_events_for_listener = short_events.clone();
    app.listen_any("recording-too-short", move |event| {
        short_events_for_listener
            .lock()
            .unwrap()
            .push(serde_json::from_str(event.payload()).unwrap());
    });
    assert!(app.get_webview_window("pill").is_none());
    emit_recording_too_short_feedback(app.handle(), "0.5", 42);
    assert_eq!(
        short_events.lock().unwrap().as_slice(),
        &[serde_json::json!({"generation":42,"mode":"toggle","renderer_epoch":0})]
    );
}

#[test]
fn upload_cloud_translate_guard_rejects_unsupported_providers() {
    for provider in CloudProvider::ALL {
        let error = ensure_cloud_task_supported(
            *provider,
            true,
            crate::transcription::TranscriptionSource::AudioFile,
        )
        .expect_err("translate-to-English must be rejected");

        assert_eq!(error.code, TranscriptionErrorCode::EngineUnavailable);
        assert!(error.user_message.contains("translate to English"));
    }
}

#[test]
fn is_non_speech_transcript_matches_blank_and_noise_tokens() {
    assert!(is_non_speech_transcript("[SOUND]"));
    assert!(is_non_speech_transcript("(silence)"));
    assert!(is_non_speech_transcript("[music]"));
    assert!(is_non_speech_transcript("  [NOISE]\n"));
    assert!(is_non_speech_transcript("[InAuDiBlE]"));
}

#[test]
fn is_non_speech_transcript_rejects_prose_and_embedded_tokens() {
    assert!(!is_non_speech_transcript("Please write this down."));
    assert!(!is_non_speech_transcript(
        "The intro has [MUSIC] before speech."
    ));
}

#[test]
fn is_non_speech_transcript_preserves_deliberate_punctuation_and_symbols() {
    for transcript in [".", ". ", "-", "...", "?,", "@", "#", "✅", "42", "....."] {
        assert!(!is_non_speech_transcript(transcript));
    }
}
#[test]
fn remote_transcription_result_preserves_server_metadata() {
    let job = build_transcription_job(
        crate::transcription::TranscriptionSource::DesktopRecording,
        "remote",
        "remote-placeholder",
        Some("en".to_string()),
        false,
    );
    let result = build_remote_transcription_result(
        &job,
        crate::remote::server::TranscribeResponse {
            text: "hello world".to_string(),
            duration_ms: 1234,
            model: "base.en".to_string(),
            transcript_language: Some("en".to_string()),
        },
    );

    assert_eq!(result.raw_text, "hello world");
    assert_eq!(result.model, "base.en");
    assert_eq!(result.transcript_language.as_deref(), Some("en"));
    assert_eq!(result.timings.processing_duration_ms, Some(1234));
}

#[test]
fn build_writing_history_metadata_uses_safe_fields_only() {
    let transcription = crate::transcription::TranscriptionResult::new(
        &build_transcription_job(
            crate::transcription::TranscriptionSource::DesktopRecording,
            "whisper",
            "base",
            Some("en".to_string()),
            false,
        ),
        "raw transcript",
    )
    .with_transcript_language(Some("en".to_string()));
    let writing_result = crate::writing::WritingResult {
        usage_hits: vec![],
        raw_text: "raw transcript".to_string(),
        final_text: "final transcript".to_string(),
        output_language: "en".to_string(),
        mode: crate::ai::prompts::EnhancementPreset::CleanDictation,
        pre_polish_text: Some("private deterministic text".into()),
        ai_applied: true,
        applied_operations: vec![crate::writing::AppliedWritingOperation {
            kind: crate::writing::WritingOperationKind::AiCleanup,
            detail: "Applied cleanup".to_string(),
        }],
        warnings: vec![],
        context_hint: Some(crate::writing::ContextHint {
            app_name: Some("Slack".to_string()),
            polish_destination: None,
            window_title: Some("Secret DM subject line".to_string()),
            process_path: Some("/Applications/Slack.app".to_string()),
            category: Some(crate::writing::AppCategory::Chat),
        }),
        stage_timings: crate::writing::WritingStageTimings {
            deterministic_ms: 12,
            ai_polish_ms: Some(34),
            insertion_ms: None,
        },
        polish_enabled: true,
        ai_execution: Some(crate::writing::AiExecutionMetadata {
            provider_id: "pi".to_string(),
            model_id: "gpt-5.6-luna".to_string(),
        }),
        ai_error: None,
    };

    let metadata = build_writing_history_metadata(&transcription, Some(&writing_result));
    assert_eq!(metadata["output_language"], "en");
    assert!(metadata.get("raw_text").is_none());
    assert!(metadata.get("final_text").is_none());
    assert_eq!(metadata["original_text"], "raw transcript");
    assert!(!metadata.to_string().contains("private deterministic text"));
    assert!(!serde_json::to_string(&writing_result)
        .unwrap()
        .contains("private deterministic text"));
    assert_eq!(metadata["stage_timings"]["deterministic_ms"], 12);
    assert_eq!(metadata["stage_timings"]["ai_polish_ms"], 34);

    // Privacy: window_title must NEVER be serialized into history.
    let hint = &metadata["context_hint"];
    assert_eq!(hint["app_name"].as_str().unwrap(), "Slack");
    assert_eq!(hint["category"].as_str().unwrap(), "chat");
    assert!(
        hint.get("window_title").is_none(),
        "window_title must NOT be serialized into history"
    );
    assert_eq!(metadata["ai_provider"].as_str(), Some("pi"));
    assert_eq!(metadata["ai_model"].as_str(), Some("gpt-5.6-luna"));
}

#[test]
fn build_writing_history_metadata_omits_original_text_when_ai_not_applied() {
    let transcription = crate::transcription::TranscriptionResult::new(
        &build_transcription_job(
            crate::transcription::TranscriptionSource::DesktopRecording,
            "whisper",
            "base",
            Some("en".to_string()),
            false,
        ),
        "raw transcript",
    )
    .with_transcript_language(Some("en".to_string()));
    let writing_result = crate::writing::WritingResult {
        usage_hits: vec![],
        raw_text: "raw transcript".to_string(),
        final_text: "deterministic transcript".to_string(),
        output_language: "en".to_string(),
        mode: crate::ai::prompts::EnhancementPreset::CleanDictation,
        pre_polish_text: None,
        ai_applied: false,
        applied_operations: vec![],
        warnings: vec![],
        context_hint: None,
        stage_timings: crate::writing::WritingStageTimings::default(),
        polish_enabled: true,
        ai_execution: None,
        ai_error: None,
    };

    let metadata = build_writing_history_metadata(&transcription, Some(&writing_result));
    assert!(metadata.get("original_text").is_none());
}

#[test]
fn build_writing_history_metadata_omits_original_text_when_raw_equals_final() {
    let transcription = crate::transcription::TranscriptionResult::new(
        &build_transcription_job(
            crate::transcription::TranscriptionSource::DesktopRecording,
            "whisper",
            "base",
            Some("en".to_string()),
            false,
        ),
        "same text",
    )
    .with_transcript_language(Some("en".to_string()));
    let writing_result = crate::writing::WritingResult {
        usage_hits: vec![],
        raw_text: "same text".to_string(),
        final_text: "same text".to_string(),
        output_language: "en".to_string(),
        mode: crate::ai::prompts::EnhancementPreset::CleanDictation,
        pre_polish_text: None,
        ai_applied: true,
        applied_operations: vec![],
        warnings: vec![],
        context_hint: None,
        stage_timings: crate::writing::WritingStageTimings::default(),
        polish_enabled: true,
        ai_execution: None,
        ai_error: None,
    };

    let metadata = build_writing_history_metadata(&transcription, Some(&writing_result));
    assert!(metadata.get("original_text").is_none());
}

#[test]
fn build_translation_failed_history_metadata_marks_untranslated_row() {
    let metadata = build_translation_failed_history_metadata("es");
    assert_eq!(metadata["translation_failed"].as_bool(), Some(true));
    assert_eq!(metadata["target_language"].as_str(), Some("es"));
}

#[test]
fn desktop_ai_polish_failure_delivers_saves_once_and_emits_failure() {
    let transcription = crate::transcription::TranscriptionResult::new(
        &build_transcription_job(
            crate::transcription::TranscriptionSource::DesktopRecording,
            "whisper",
            "base",
            Some("en".to_string()),
            false,
        ),
        "raw transcript",
    )
    .with_transcript_language(Some("en".to_string()));
    let writing_result = crate::writing::WritingResult {
        usage_hits: vec![],
        raw_text: "raw transcript".to_string(),
        final_text: "deterministic transcript".to_string(),
        output_language: "en".to_string(),
        mode: crate::ai::prompts::EnhancementPreset::CleanDictation,
        pre_polish_text: None,
        ai_applied: false,
        applied_operations: vec![crate::writing::AppliedWritingOperation {
            kind: crate::writing::WritingOperationKind::Replacement,
            detail: "Applied replacement".to_string(),
        }],
        warnings: vec![crate::writing::WritingWarning {
            code: "ai_formatting_failed".to_string(),
            message: "AI formatting failed (timed out); used deterministic text instead"
                .to_string(),
        }],
        context_hint: None,
        stage_timings: crate::writing::WritingStageTimings::default(),
        polish_enabled: true,
        ai_execution: None,
        ai_error: Some(crate::ai::error::AiProviderError::Timeout),
    };

    let plan = plan_desktop_writing_success(&transcription, &writing_result);

    assert!(plan.should_deliver);
    assert_eq!(plan.final_text, "deterministic transcript");
    assert_eq!(plan.save_history_entries, 1);
    assert_eq!(
        writing_result.ai_error,
        Some(crate::ai::error::AiProviderError::Timeout)
    );
    assert_eq!(
        ai_failure_payload(writing_result.ai_error.as_ref().unwrap())["category"].as_str(),
        Some("timeout")
    );
    let metadata = plan.writing_metadata.unwrap();
    assert_eq!(metadata["ai_applied"].as_bool(), Some(false));
    assert_eq!(
        metadata["warnings"][0]["code"].as_str(),
        Some("ai_formatting_failed")
    );
}

#[test]
fn ai_polish_failure_payload_keeps_enhancing_failed_compatible() {
    let payload = ai_failure_payload(&crate::ai::error::AiProviderError::RateLimited);

    assert_eq!(payload["category"], "rate_limited");
    assert_eq!(payload["message"], "rate limited");
}

#[test]
fn ai_polish_failure_notice_returns_short_human_message() {
    let notice = ai_failure_notice(&crate::ai::error::AiProviderError::BadResponse);
    assert_eq!(notice, "AI service error");
    assert!(!notice.contains("unpolished"), "must not say 'unpolished'");
    assert!(
        !notice.contains("bad response"),
        "must not leak raw variant label"
    );
}

#[test]
fn ai_polish_auth_errors_are_detected_for_settings_notice() {
    assert!(is_ai_auth_error(
        &crate::ai::error::AiProviderError::MissingApiKey
    ));
    assert!(is_ai_auth_error(
        &crate::ai::error::AiProviderError::InvalidApiKey
    ));
    assert!(!is_ai_auth_error(
        &crate::ai::error::AiProviderError::Timeout
    ));
}

#[test]
fn ai_polish_failure_categories_cover_empty_and_timeout_fallbacks() {
    assert_eq!(
        ai_failure_category(&crate::ai::error::AiProviderError::BadResponse),
        "bad_response"
    );
    assert_eq!(
        ai_failure_category(&crate::ai::error::AiProviderError::Timeout),
        "timeout"
    );
}

#[test]
fn completed_retranscription_clears_stale_failure_metadata() {
    let mut map = serde_json::Map::new();
    map.insert(
        "recording_file".to_string(),
        serde_json::Value::String("sample.wav".to_string()),
    );
    map.insert(
        "error_kind".to_string(),
        serde_json::Value::String("remote_timeout".to_string()),
    );
    map.insert(
        "error_detail".to_string(),
        serde_json::Value::String("timed out".to_string()),
    );
    map.insert(
        "error_body".to_string(),
        serde_json::Value::String("body".to_string()),
    );
    map.insert(
        "can_retry_from_history".to_string(),
        serde_json::Value::Bool(true),
    );

    sync_retranscription_failure_metadata(&mut map, TranscriptionStatus::Completed, "done");

    assert!(!map.contains_key("error_kind"));
    assert!(!map.contains_key("error_detail"));
    assert!(!map.contains_key("error_body"));
    assert!(!map.contains_key("can_retry_from_history"));
}

#[test]
fn failed_retranscription_rewrites_failure_metadata() {
    let mut map = serde_json::Map::new();
    map.insert(
        "recording_file".to_string(),
        serde_json::Value::String("sample.wav".to_string()),
    );
    map.insert(
        "error_kind".to_string(),
        serde_json::Value::String("remote_timeout".to_string()),
    );
    map.insert(
        "error_detail".to_string(),
        serde_json::Value::String("timed out".to_string()),
    );
    map.insert(
        "error_body".to_string(),
        serde_json::Value::String("body".to_string()),
    );

    sync_retranscription_failure_metadata(
        &mut map,
        TranscriptionStatus::Failed,
        "Re-transcription failed: Error: remote offline",
    );

    assert!(!map.contains_key("error_kind"));
    assert!(!map.contains_key("error_body"));
    assert_eq!(
        map.get("error_detail").and_then(serde_json::Value::as_str),
        Some("Re-transcription failed: Error: remote offline")
    );
    assert_eq!(
        map.get("can_retry_from_history")
            .and_then(serde_json::Value::as_bool),
        Some(true)
    );
}

#[test]
fn stop_in_flight_guard_blocks_duplicates_and_resets_on_drop() {
    let flag = StopInFlightGuard::flag();
    let take = super::current_recording_generation();

    {
        let _guard = StopInFlightGuard::try_acquire(flag.clone(), take)
            .expect("first stop owner should acquire guard");
        assert!(
            StopInFlightGuard::try_acquire(flag.clone(), take).is_none(),
            "duplicate stop owner must be rejected"
        );
    }

    assert!(
        StopInFlightGuard::try_acquire(flag, take).is_some(),
        "dropping the guard should release the stop owner flag"
    );
}

#[test]
fn a_stop_never_takes_over_a_kept_retry_setup() {
    let flag = StopInFlightGuard::flag();
    let take = super::current_recording_generation();

    let setup = StopInFlightGuard::try_acquire_for_retry(flag.clone()).unwrap();
    assert!(StopInFlightGuard::try_acquire(flag.clone(), take).is_none());
    assert!(StopInFlightGuard::try_acquire(flag.clone(), take.wrapping_add(1)).is_none());
    drop(setup);

    let stop = StopInFlightGuard::try_acquire(flag.clone(), take).unwrap();
    assert!(StopInFlightGuard::try_acquire_for_retry(flag.clone()).is_none());
    drop(stop);
    assert!(!StopInFlightGuard::is_held(&flag));
}

#[test]
fn duplicate_stop_no_recorder_does_not_reset_idle_over_owned_flow() {
    assert!(stop_should_reset_to_idle(RecordingState::Recording));
    assert!(stop_should_reset_to_idle(RecordingState::Idle));
    assert!(stop_should_reset_to_idle(RecordingState::Starting));
    assert!(stop_should_reset_to_idle(RecordingState::Error));
    assert!(!stop_should_reset_to_idle(RecordingState::Stopping));
    assert!(!stop_should_reset_to_idle(RecordingState::Transcribing));
}

#[test]
fn silence_terminal_events_are_ignored_outside_recording() {
    assert!(silence_event_runs_in_state(RecordingState::Recording));
    assert!(!silence_event_runs_in_state(RecordingState::Starting));
    assert!(!silence_event_runs_in_state(RecordingState::Stopping));
    assert!(!silence_event_runs_in_state(RecordingState::Transcribing));
    assert!(!silence_event_runs_in_state(RecordingState::Idle));
    assert!(!silence_event_runs_in_state(RecordingState::Error));
}

#[test]
fn silence_timeout_with_speech_transcribes_and_no_speech_discards() {
    // Never-lose-speech: a timeout AFTER captured speech must stop+transcribe,
    // never discard.
    assert_eq!(
        silence_timeout_disposition(SilenceDetectorEvent::TimeoutWithSpeech),
        Some(SilenceTimeoutDisposition::StopAndTranscribe)
    );
    // A timeout with no speech for the whole window discards.
    assert_eq!(
        silence_timeout_disposition(SilenceDetectorEvent::TimeoutNoSpeech),
        Some(SilenceTimeoutDisposition::CancelAndDiscard)
    );
    // Non-terminal events carry no terminal disposition.
    for event in [
        SilenceDetectorEvent::Clear,
        SilenceDetectorEvent::DeadMicWarn,
        SilenceDetectorEvent::LongSilenceWarn,
    ] {
        assert_eq!(silence_timeout_disposition(event), None);
    }
}

#[test]
fn early_pill_is_hidden_only_when_nothing_needs_it() {
    use super::early_pill_unneeded;
    assert!(early_pill_unneeded(
        "when_recording",
        RecordingState::Idle,
        false
    ));
    assert!(early_pill_unneeded(
        "when_recording",
        RecordingState::Error,
        false
    ));
    // A card owns the window, or a newer take is already starting or recording.
    assert!(!early_pill_unneeded(
        "when_recording",
        RecordingState::Idle,
        true
    ));
    assert!(!early_pill_unneeded(
        "when_recording",
        RecordingState::Starting,
        false
    ));
    assert!(!early_pill_unneeded(
        "when_recording",
        RecordingState::Recording,
        false
    ));
    // `always` keeps the window; `never` never showed it early.
    assert!(!early_pill_unneeded("always", RecordingState::Idle, false));
    assert!(!early_pill_unneeded("never", RecordingState::Idle, false));
}

#[test]
fn should_hide_pill_when_idle_for_never() {
    assert!(should_hide_pill_when_idle("never"));
}

#[test]
fn should_hide_pill_when_idle_for_when_recording() {
    assert!(should_hide_pill_when_idle("when_recording"));
}

#[test]
fn should_hide_pill_when_idle_for_always() {
    assert!(!should_hide_pill_when_idle("always"));
}

#[test]
fn delivery_waits_for_focus_only_after_the_pill_hid() {
    assert_eq!(super::focus_settle_after_hide(false), None);
    assert_eq!(
        super::focus_settle_after_hide(true),
        Some(std::time::Duration::from_millis(20))
    );
}

#[test]
fn recording_license_state_is_loading_when_cache_absent() {
    assert_eq!(
        recording_license_state(&RuntimeLicenseCache::Loading),
        RecordingLicenseState::Loading
    );
}

#[test]
fn recording_license_state_requires_recovery_after_failed_check() {
    assert_eq!(
        recording_license_state(&RuntimeLicenseCache::Failed),
        RecordingLicenseState::CheckFailed
    );
}

#[test]
fn recording_license_state_blocks_expired_license() {
    let cached = cached_license(LicenseState::Expired);
    assert_eq!(
        recording_license_state(&RuntimeLicenseCache::Ready(cached)),
        RecordingLicenseState::Blocked
    );
}

#[test]
fn recording_license_state_requires_verification_after_offline_deadline() {
    let mut cached = cached_license(LicenseState::Licensed);
    cached.status.verification_state = Some(crate::license::LicenseVerificationState::Verified);
    cached.status.verification_expires_at = Some(chrono::Utc::now() - chrono::Duration::seconds(1));
    assert_eq!(
        recording_license_state(&RuntimeLicenseCache::Ready(cached)),
        RecordingLicenseState::VerificationRequired
    );
}

#[test]
fn recording_license_state_blocks_missing_license() {
    let cached = cached_license(LicenseState::None);
    assert_eq!(
        recording_license_state(&RuntimeLicenseCache::Ready(cached)),
        RecordingLicenseState::Blocked
    );
}

#[test]
fn recording_license_state_allows_trial_and_licensed() {
    let trial = cached_license(LicenseState::Trial);
    let licensed = cached_license(LicenseState::Licensed);
    assert_eq!(
        recording_license_state(&RuntimeLicenseCache::Ready(trial)),
        RecordingLicenseState::Ready
    );
    assert_eq!(
        recording_license_state(&RuntimeLicenseCache::Ready(licensed)),
        RecordingLicenseState::Ready
    );
}

#[test]
fn normalized_temp_file_removes_file_on_drop() {
    let path =
        std::env::temp_dir().join(format!("voicetypr-normalized-{}.wav", std::process::id()));
    fs::write(&path, b"temp audio").unwrap();

    {
        let temp_file = NormalizedTempFile::new(path.clone());
        assert!(temp_file.path().exists());
    }

    assert!(!path.exists());
}

#[test]
fn failed_history_row_content_is_truthful_and_structured() {
    let row = build_failed_transcription_row(
        &TranscriptionFailure::Remote(RemoteClientError::HttpStatus {
            endpoint: RemoteEndpoint::Transcribe,
            status: StatusCode::BAD_GATEWAY,
            body: Some("upstream unavailable".to_string()),
        }),
        "base.en",
        "recordings/failure.wav",
    );

    assert_eq!(row["status"].as_str().unwrap(), "failed");
    assert_eq!(row["error_kind"].as_str().unwrap(), "remote_http_status");
    assert_eq!(
        row["error_detail"].as_str().unwrap(),
        "Server error: 502 Bad Gateway"
    );
    assert_eq!(
        row["recording_file"].as_str().unwrap(),
        "recordings/failure.wav"
    );
    assert_eq!(row["model"].as_str().unwrap(), "base.en");
    assert!(row["can_retry_from_history"].as_bool().unwrap());
    assert_ne!(
        row["text"].as_str().unwrap(),
        "Remote server unreachable - re-transcribe to get text"
    );
}

#[test]
fn failed_history_row_supports_local_engine_failures() {
    let row = build_failed_transcription_row(
        &TranscriptionFailure::local("Transcription timed out".to_string()),
        "base.en",
        "recordings/failure.wav",
    );
    assert_eq!(row["status"].as_str().unwrap(), "failed");
    assert_eq!(row["error_kind"].as_str().unwrap(), "local");
    assert_eq!(
        row["error_detail"].as_str().unwrap(),
        "Transcription timed out"
    );
    assert!(row["can_retry_from_history"].as_bool().unwrap());
    assert!(row["error_body"].is_null());
}

#[test]
fn an_engine_timeout_is_kept_and_offered_for_retry() {
    let timeout = super::desktop_failure_from_transcription_error(
        crate::transcription::error::TranscriptionError::new(
            TranscriptionErrorCode::Timeout,
            crate::transcription::TranscriptionSource::DesktopRecording,
            "Transcription timed out",
        ),
    );
    for engine in [
        crate::transcription::engines::ActiveEngineSelection::Whisper {
            model_name: "base".into(),
            model_path: std::path::PathBuf::new(),
        },
        crate::transcription::engines::ActiveEngineSelection::Parakeet {
            model_name: "parakeet-tdt-0.6b-v3".into(),
        },
    ] {
        assert!(crate::recording::island::recovery_for_failure(&timeout, &engine).is_some());
    }
    assert!(super::should_save_recording_audio(false, Some(&timeout)));
    assert!(!timeout.message().to_ascii_lowercase().contains("cancelled"));
}

#[test]
fn is_retryable_failure_excludes_cancellation_and_too_short() {
    assert!(
        TranscriptionFailure::local("Transcription timed out".to_string()).is_retryable_failure()
    );
    assert!(TranscriptionFailure::local("OpenAI error: 500".to_string()).is_retryable_failure());
    assert!(
        !TranscriptionFailure::local("Transcription cancelled".to_string()).is_retryable_failure()
    );
    assert!(!TranscriptionFailure::local("Recording too short".to_string()).is_retryable_failure());
}

// --- build_writing_history_metadata tests ---

fn minimal_transcription_result() -> crate::transcription::TranscriptionResult {
    use crate::transcription::{TranscriptionSource, TranscriptionTask, TranscriptionTimings};
    crate::transcription::TranscriptionResult {
        raw_text: "hello world".into(),
        whisper_style_hint_sent: false,
        engine: "whisper".into(),
        model: "base.en".into(),
        spoken_language: Some("en".into()),
        transcript_language: Some("en".into()),
        task: TranscriptionTask::Transcribe,
        source: TranscriptionSource::AudioFile,
        segments: None,
        words: None,
        timings: TranscriptionTimings {
            audio_duration_ms: Some(5000),
            processing_duration_ms: Some(1200),
            spans_ms: None,
        },
    }
}

fn minimal_writing_result_with_hint() -> crate::writing::WritingResult {
    crate::writing::WritingResult {
        usage_hits: vec![],
        raw_text: "hello world".into(),
        final_text: "hello world".into(),
        output_language: "en".into(),
        mode: crate::ai::prompts::EnhancementPreset::PersonalDictation,
        pre_polish_text: None,
        ai_applied: true,
        applied_operations: vec![],
        warnings: vec![],
        context_hint: Some(crate::writing::ContextHint {
            app_name: Some("Finder".into()),
            ..Default::default()
        }),
        stage_timings: crate::writing::WritingStageTimings::default(),
        polish_enabled: true,
        ai_execution: None,
        ai_error: None,
    }
}

#[test]
fn writing_metadata_without_writing_has_base_fields_only() {
    let tr = minimal_transcription_result();
    let meta = build_writing_history_metadata(&tr, None);
    let obj = meta.as_object().unwrap();

    // Always-present fields
    assert_eq!(obj["source"].as_str().unwrap(), "audio_file");
    assert_eq!(obj["engine"].as_str().unwrap(), "whisper");
    assert!(!obj["diarized"].as_bool().unwrap());
    assert_eq!(obj["audio_duration_ms"].as_u64().unwrap(), 5000);
    assert_eq!(obj["processing_duration_ms"].as_u64().unwrap(), 1200);

    // Writing-specific fields must be ABSENT
    assert!(
        !obj.contains_key("context_hint"),
        "context_hint must be absent"
    );
    assert!(!obj.contains_key("mode"), "mode must be absent");
    assert!(!obj.contains_key("ai_applied"), "ai_applied must be absent");
    assert!(
        !obj.contains_key("output_language"),
        "output_language must be absent"
    );
    assert!(
        !obj.contains_key("applied_operations"),
        "applied_operations must be absent"
    );
    assert!(!obj.contains_key("warnings"), "warnings must be absent");
}

#[test]
fn writing_metadata_diarized_true_when_words_present() {
    let mut tr = minimal_transcription_result();
    tr.words = Some(vec![]);
    let meta = build_writing_history_metadata(&tr, None);
    assert!(meta["diarized"].as_bool().unwrap());
}

#[test]
fn writing_metadata_timings_omitted_when_none() {
    let mut tr = minimal_transcription_result();
    tr.timings.audio_duration_ms = None;
    tr.timings.processing_duration_ms = None;
    let meta = build_writing_history_metadata(&tr, None);
    let obj = meta.as_object().unwrap();
    assert!(!obj.contains_key("audio_duration_ms"));
    assert!(!obj.contains_key("processing_duration_ms"));
}

#[test]
fn writing_metadata_with_writing_result_includes_all_fields() {
    let tr = minimal_transcription_result();
    let wr = minimal_writing_result_with_hint();
    let meta = build_writing_history_metadata(&tr, Some(&wr));
    let obj = meta.as_object().unwrap();

    // Base fields still present
    assert_eq!(obj["source"].as_str().unwrap(), "audio_file");
    assert_eq!(obj["engine"].as_str().unwrap(), "whisper");
    assert!(!obj["diarized"].as_bool().unwrap());

    // Writing fields present
    assert_eq!(obj["mode"].as_str().unwrap(), "PersonalDictation");
    assert_eq!(obj["output_language"].as_str().unwrap(), "en");
    assert!(obj["ai_applied"].as_bool().unwrap());
    assert!(obj.contains_key("applied_operations"));
    assert!(obj.contains_key("warnings"));

    // context_hint present with expected values
    let hint = &obj["context_hint"];
    assert_eq!(hint["app_name"].as_str().unwrap(), "Finder");
}

// --- save_transcription metadata persistence ---

#[test]
fn save_transcription_with_metadata_sets_writing_key() {
    // Verify the JSON assembly logic: Some(metadata) → data["writing"] is populated.
    let metadata =
        serde_json::json!({ "source": "audio_file", "engine": "whisper", "diarized": false });
    let mut data = serde_json::json!({ "text": "hi", "model": "base.en", "timestamp": "t" });
    if let Some(m) = Some(metadata.clone()) {
        data["writing"] = m;
    }
    assert_eq!(data["writing"]["source"].as_str().unwrap(), "audio_file");
    assert!(!data["writing"]["diarized"].as_bool().unwrap());
}

#[test]
fn save_transcription_without_metadata_no_writing_key() {
    // Verify the JSON assembly logic: None → data["writing"] is absent.
    let mut data = serde_json::json!({ "text": "hi", "model": "base.en", "timestamp": "t" });
    let writing_metadata: Option<serde_json::Value> = None;
    if let Some(m) = writing_metadata {
        data["writing"] = m;
    }
    assert!(!data.as_object().unwrap().contains_key("writing"));
}

#[test]
fn ai_failure_notice_network_returns_short_human_message() {
    use crate::ai::error::AiProviderError;
    let notice = ai_failure_notice(&AiProviderError::Network);
    assert_eq!(notice, "Couldn't reach the AI service");
    // Must not expose internal error jargon or the old "unpolished text" phrasing
    assert!(!notice.contains("unpolished"));
    assert!(!notice.contains("inserted"));
    assert!(notice.len() < 60);
}

#[test]
fn ai_failure_notice_auth_errors_stay_short_and_calm() {
    use crate::ai::error::AiProviderError;
    for variant in [
        AiProviderError::MissingApiKey,
        AiProviderError::InvalidApiKey,
    ] {
        let notice = ai_failure_notice(&variant);
        assert!(
            !notice.contains("unpolished"),
            "must not say 'unpolished': {notice}"
        );
        assert!(
            !notice.contains("AI polish failed"),
            "must not expose internal prefix: {notice}"
        );
        assert!(notice.len() < 60, "must be short: {notice}");
    }
}

#[test]
fn ai_failure_notice_covers_all_variants_without_internal_strings() {
    use crate::ai::error::AiProviderError;
    let variants = [
        AiProviderError::MissingApiKey,
        AiProviderError::InvalidApiKey,
        AiProviderError::InvalidModel,
        AiProviderError::UnsupportedProvider,
        AiProviderError::Timeout,
        AiProviderError::Canceled,
        AiProviderError::RateLimited,
        AiProviderError::ServiceUnavailable,
        AiProviderError::Network,
        AiProviderError::BadResponse,
        AiProviderError::Internal,
    ];
    for variant in variants {
        let notice = ai_failure_notice(&variant);
        assert!(
            !notice.contains("unpolished"),
            "internal phrasing in: {notice}"
        );
        assert!(
            !notice.contains("AI polish failed"),
            "internal prefix in: {notice}"
        );
        assert!(notice.len() < 60, "too long: {notice}");
        // Must start with something legible (not lowercase "ai" etc.)
        assert!(
            notice.starts_with(|c: char| c.is_uppercase() || c == '\''),
            "should start with uppercase or apostrophe: {notice}"
        );
    }
}

fn unique_side_effect_path(label: &str) -> std::path::PathBuf {
    static COUNTER: AtomicU64 = AtomicU64::new(0);
    let n = COUNTER.fetch_add(1, Ordering::SeqCst);
    std::env::temp_dir().join(format!("voicetypr-{label}-{}-{n}.json", std::process::id()))
}

#[test]
fn persist_if_current_skips_stale_generation_and_cancel() {
    let _lifecycle_guard = crate::tests::RECORDING_LIFECYCLE_TEST_LOCK
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    let app_state = AppState::new();
    let generation = begin_recording_generation();
    let mut commits = 0;

    let committed = persist_if_current(&app_state, generation, || {
        commits += 1;
        "committed"
    });
    assert_eq!(committed, Some("committed"));
    assert_eq!(commits, 1);

    let stale_generation = generation;
    let _new_generation = begin_recording_generation();
    let skipped_stale = persist_if_current(&app_state, stale_generation, || {
        commits += 1;
        "stale"
    });
    assert_eq!(skipped_stale, None);
    assert_eq!(commits, 1, "stale generation must not run commit");

    let current_generation = begin_recording_generation();
    app_state.request_cancellation();
    let skipped_cancel = persist_if_current(&app_state, current_generation, || {
        commits += 1;
        "cancelled"
    });
    assert_eq!(skipped_cancel, None);
    assert_eq!(commits, 1, "cancelled generation must not run commit");
}

#[tokio::test(flavor = "current_thread")]
#[allow(clippy::await_holding_lock)] // process-wide test serialization lock; current-thread runtime
async fn stale_task_cannot_clear_newer_in_flight_tracker() {
    let _lifecycle_guard = crate::tests::RECORDING_LIFECYCLE_TEST_LOCK
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    let stale_generation = begin_recording_generation();
    let stale_path = unique_side_effect_path("stale-audio");
    fs::write(&stale_path, b"stale audio").unwrap();
    set_in_flight_transcription_audio(stale_generation, stale_path.clone());

    let newer_generation = begin_recording_generation();
    let newer_path = unique_side_effect_path("newer-audio");
    fs::write(&newer_path, b"newer audio").unwrap();
    set_in_flight_transcription_audio(newer_generation, newer_path.clone());

    let stale_path_for_task = stale_path.clone();
    tokio::spawn(async move {
        finalize_in_flight_audio(stale_generation, &stale_path_for_task);
    })
    .await
    .unwrap();

    assert!(
        !stale_path.exists(),
        "stale task still removes its own temp file"
    );
    let tracked = take_in_flight_transcription_audio();
    assert_eq!(
        tracked.as_ref(),
        Some(&newer_path),
        "stale finalization must not clear the newer generation tracker"
    );
    if let Some(path) = tracked {
        let _ = fs::remove_file(path);
    }
}

#[tokio::test(flavor = "current_thread")]
#[allow(clippy::await_holding_lock)] // process-wide test serialization lock; current-thread runtime
async fn failed_history_after_late_cancel_is_skipped_at_commit_site() {
    let _lifecycle_guard = crate::tests::RECORDING_LIFECYCLE_TEST_LOCK
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    let generation = begin_recording_generation();
    let app_state = Arc::new(AppState::new());
    let history_path = unique_side_effect_path("failed-history");
    let row = build_failed_transcription_row(
        &TranscriptionFailure::local("Transcription timed out".to_string()),
        "base.en",
        "recording.wav",
    );
    let (ready_tx, ready_rx) = tokio::sync::oneshot::channel();
    let (go_tx, go_rx) = tokio::sync::oneshot::channel();
    let state_for_task = app_state.clone();
    let path_for_task = history_path.clone();

    let task = tokio::spawn(async move {
        ready_tx.send(()).unwrap();
        go_rx.await.unwrap();
        persist_if_current(state_for_task.as_ref(), generation, || {
            fs::write(&path_for_task, row.to_string()).unwrap();
        })
    });

    ready_rx.await.unwrap();
    app_state.request_cancellation();
    go_tx.send(()).unwrap();

    assert_eq!(task.await.unwrap(), None);
    assert!(
        !history_path.exists(),
        "late cancel must skip the failed-history write"
    );
}

#[tokio::test(flavor = "current_thread")]
#[allow(clippy::await_holding_lock)] // process-wide test serialization lock; current-thread runtime
async fn translation_failed_history_after_late_cancel_is_skipped_at_commit_site() {
    let _lifecycle_guard = crate::tests::RECORDING_LIFECYCLE_TEST_LOCK
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    let generation = begin_recording_generation();
    let app_state = Arc::new(AppState::new());
    let history_path = unique_side_effect_path("translation-history");
    let row = serde_json::json!({
        "text": "raw transcript",
        "model": "base.en",
        "timestamp": chrono::Utc::now().to_rfc3339(),
        "writing": build_translation_failed_history_metadata("es"),
    });
    let (ready_tx, ready_rx) = tokio::sync::oneshot::channel();
    let (go_tx, go_rx) = tokio::sync::oneshot::channel();
    let state_for_task = app_state.clone();
    let path_for_task = history_path.clone();

    let task = tokio::spawn(async move {
        ready_tx.send(()).unwrap();
        go_rx.await.unwrap();
        persist_if_current(state_for_task.as_ref(), generation, || {
            fs::write(&path_for_task, row.to_string()).unwrap();
        })
    });

    ready_rx.await.unwrap();
    app_state.request_cancellation();
    go_tx.send(()).unwrap();

    assert_eq!(task.await.unwrap(), None);
    assert!(
        !history_path.exists(),
        "late cancel must skip the translation-failed history write"
    );
}

#[tokio::test(flavor = "current_thread")]
#[allow(clippy::await_holding_lock)] // process-wide test serialization lock; current-thread runtime
async fn cancel_between_gate_and_spawned_history_save_is_rechecked_inside_task() {
    let _lifecycle_guard = crate::tests::RECORDING_LIFECYCLE_TEST_LOCK
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    let generation = begin_recording_generation();
    let app_state = Arc::new(AppState::new());
    let history_path = unique_side_effect_path("spawned-history");
    assert!(
        !super::delivery_aborted(app_state.is_cancellation_requested(), generation),
        "outer delivery gate passes before the spawned save is queued"
    );

    let (ready_tx, ready_rx) = tokio::sync::oneshot::channel();
    let (go_tx, go_rx) = tokio::sync::oneshot::channel();
    let state_for_task = app_state.clone();
    let path_for_task = history_path.clone();

    let save_task = tokio::spawn(async move {
        ready_tx.send(()).unwrap();
        go_rx.await.unwrap();
        persist_if_current(state_for_task.as_ref(), generation, || {
            fs::write(&path_for_task, "history row").unwrap();
        })
    });

    ready_rx.await.unwrap();
    app_state.request_cancellation();
    go_tx.send(()).unwrap();

    assert_eq!(save_task.await.unwrap(), None);
    assert!(
        !history_path.exists(),
        "spawned history task must recheck cancellation at the write site"
    );
}
/// Build a minimal RecordingConfig pinned to the Parakeet engine with a
/// non-empty model. Only the guard-relevant fields matter; the rest are
/// inert defaults.
fn parakeet_recording_config() -> RecordingConfig {
    RecordingConfig {
        show_pill_widget: true,
        pill_indicator_mode: "when_recording".to_string(),
        ai_enabled: false,
        ai_provider: String::new(),
        ai_model: String::new(),
        current_model: "parakeet-rtc-1.6b".to_string(),
        current_engine: "parakeet".to_string(),
        spoken_languages: vec!["en".to_string()],
        auto_router_v2_reroute_enabled: false,
        speech_language: "en".to_string(),
        language: crate::menu::languages::LanguageResolution::Honoured {
            language: "en".to_string(),
        },
        transcription_task: "transcribe".to_string(),
        final_text_language: "en".to_string(),
        show_recording_status: true,
        loaded_at: std::time::Instant::now(),
    }
}

#[test]
fn soniox_stream_sink_eligibility_requires_transcribe_and_key() {
    let mut config = parakeet_recording_config();
    config.current_engine = "soniox".to_string();
    assert!(super::soniox_stream_sink_eligible(
        true, true, &config, true
    ));
    assert!(!super::soniox_stream_sink_eligible(
        true, true, &config, false
    ));
    assert!(!super::soniox_stream_sink_eligible(
        false, true, &config, true
    ));
    assert!(!super::soniox_stream_sink_eligible(
        true, false, &config, true
    ));

    config.transcription_task = "translate_to_english".to_string();
    assert!(!super::soniox_stream_sink_eligible(
        true, true, &config, true
    ));

    config.transcription_task = "transcribe".to_string();
    for engine in ["deepgram", "whisper", "parakeet"] {
        config.current_engine = engine.to_string();
        assert!(!super::soniox_stream_sink_eligible(
            true, true, &config, true
        ));
    }
}

/// Regression: persistent dev flags (`streaming_tap_enabled` +
/// `streaming_engine_enabled` in settings) make the tap/engine booleans
/// `true` even in regular mode — `start_recording` computes them as
/// `live_preview_mode || dev_*_enabled`. The Whisper/Deepgram factories
/// guard with `!live_preview_mode`, but the Parakeet factory historically
/// omitted it. Without that guard, regular mode falls through
/// to `SlidingWindow`, which permanently bakes chunk tokens into a garbled
/// live preview. The guard must return `None` so no Parakeet preview sink is
/// built in regular mode, while still building one in live-preview mode.
#[test]
fn parakeet_stream_sink_factory_skips_regular_mode_with_dev_flags() {
    let config = parakeet_recording_config();

    // Regular mode: dev flags ON, live preview OFF → must be ineligible.
    // This is the regression: `start_recording` computes the tap/engine
    // booleans as `live_preview_mode || dev_*_enabled`, so persistent dev
    // flags make them `true` even outside live-preview. Without the
    // `live_preview_mode` term in the guard, the factory would proceed and
    // select SlidingWindow — which bakes chunk tokens permanently into a
    // garbled preview. This assertion fails without the fix.
    assert!(
        !parakeet_preview_sink_eligible(true, true, false, &config),
        "Parakeet preview must be ineligible in regular mode even with dev flags"
    );

    // Live-preview mode: same dev flags, live preview ON → eligible on macOS
    // (decode-ahead preview path preserved); the Windows ONNX backend is
    // final-only, so it stays ineligible there.
    assert_eq!(
        parakeet_preview_sink_eligible(true, true, true, &config),
        cfg!(target_os = "macos"),
        "Parakeet preview eligibility in live-preview mode"
    );

    // Guard still honors the other terms regardless of live-preview mode.
    assert!(
        !parakeet_preview_sink_eligible(true, true, true, &empty_model_config()),
        "Parakeet preview must be ineligible when no model is loaded"
    );
    let mut wrong_engine = parakeet_recording_config();
    wrong_engine.current_engine = "whisper".to_string();
    assert!(
        !parakeet_preview_sink_eligible(true, true, true, &wrong_engine),
        "Parakeet preview must be ineligible for a non-parakeet engine"
    );
}

#[test]
fn parakeet_models_route_to_their_streaming_engines() {
    use crate::parakeet::messages::ParakeetStreamEngine;

    assert_eq!(
        parakeet_stream_engine_for_model("parakeet-tdt-0.6b-v3"),
        Some(ParakeetStreamEngine::DecodeAhead)
    );
    assert_eq!(
        parakeet_stream_engine_for_model("parakeet-ultra"),
        Some(ParakeetStreamEngine::DecodeAhead)
    );
    assert_eq!(
        parakeet_stream_engine_for_model("parakeet-unified-640ms"),
        Some(ParakeetStreamEngine::UnifiedEnglish)
    );
    assert_eq!(
        parakeet_stream_engine_for_model("nemotron-multilingual-1120ms"),
        Some(ParakeetStreamEngine::NemotronMultilingual)
    );
    assert_eq!(
        parakeet_stream_engine_for_model("cohere-transcribe-2-nano-8bit"),
        None,
        "Cohere has no streaming decode, so it dictates without live preview"
    );
    assert_eq!(
        parakeet_stream_engine_for_model("cohere-transcribe-2-nano-full"),
        None
    );
}

/// RecordingConfig with an empty model — exercises the `!model.is_empty()`
/// arm of the guard independently.
fn empty_model_config() -> RecordingConfig {
    let mut config = parakeet_recording_config();
    config.current_model = String::new();
    config
}

fn mono_wav(path: &std::path::Path, frames: usize) {
    let mut wav = hound::WavWriter::create(
        path,
        hound::WavSpec {
            channels: 1,
            sample_rate: 16_000,
            bits_per_sample: 16,
            sample_format: hound::SampleFormat::Int,
        },
    )
    .unwrap();
    for _ in 0..frames {
        wav.write_sample(0i16).unwrap();
    }
    wav.finalize().unwrap();
}

#[test]
fn live_and_upload_share_lan_headers_but_keep_their_own_wav_deadlines() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("input.wav");
    mono_wav(&path, 16_000);
    let job = build_transcription_job(
        crate::transcription::TranscriptionSource::DesktopRecording,
        "remote",
        "model",
        Some("es".into()),
        true,
    );
    for source in [
        TranscriptionSource::LiveRecording,
        TranscriptionSource::Upload,
    ] {
        let (request, timeout) = super::lan::build_request(
            source,
            &path,
            vec![1, 2],
            Some(&job),
            Some("context".into()),
        );
        assert_eq!(request.source, source);
        assert_eq!(request.spoken_language.as_deref(), Some("es"));
        assert_eq!(
            request.transcription_task.as_deref(),
            Some("translate_to_english")
        );
        assert_eq!(request.context.as_deref(), Some("context"));
        assert_eq!(timeout, calculate_timeout_ms(1000, source));
    }
}

#[tokio::test]
async fn local_preparation_keeps_whisper_pcm_and_the_half_second_boundary() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("input.wav");
    assert_eq!(super::stop::too_short(&path), None);
    mono_wav(&path, 7_999);
    assert_eq!(super::stop::too_short(&path), Some("0.5"));
    mono_wav(&path, 8_000);
    assert_eq!(super::stop::too_short(&path), None);
    for whisper in [true, false] {
        let prepared = super::stop::prepare_local_audio(&path, whisper)
            .await
            .unwrap();
        assert!(prepared.path.is_file());
        assert!(prepared.metrics.is_some());
        assert_eq!(prepared.pcm.is_some(), whisper);
    }
}

#[rustfmt::skip]
#[test]
fn audio_clip_branch_precedes_every_speech_gate_engine_and_upload_in_the_stop_path() {
    let preparation_call = "    let preparation = preparation::prepare_transcription";
    let source = include_str!("audio_stop_exec/execution.rs")
        .replace(
            preparation_call,
            concat!(
                include_str!("audio_stop_exec/preparation.rs"),
                "    let preparation = preparation::prepare_transcription",
            ),
        )
        .replace("\r\n", "\n");
    let stop = source.split("async fn stop_take_with_action").nth(1).unwrap();
    let branch = stop.find("audio_clip::uses_audio_clip(task_generation)").unwrap();
    for speech_concern in [
        "classify_speech_evidence",
        "get_recording_config",
        "select_direct_engine",
        "SpeechEvidenceAttempt",
    ] {
        assert!(branch < stop.find(speech_concern).unwrap(), "audio clips must bypass {speech_concern}");
    }
    // The branch owns the take: it must not fall through into transcription afterwards.
    let after = stop[branch..]
        .split("return Ok(String::new());\n    }")
        .nth(1)
        .unwrap();
    assert!(after.contains("classify_speech_evidence"));
}
