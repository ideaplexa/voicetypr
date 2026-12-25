use super::{build_transcription_job, build_writing_history_metadata};
use crate::ai::error::AiProviderError;
use crate::ai::output_guard::OutputGuardReason;
use crate::transcription::TranscriptionSource;

fn transcription() -> crate::transcription::TranscriptionResult {
    crate::transcription::TranscriptionResult::new(
        &build_transcription_job(
            TranscriptionSource::DesktopRecording,
            "whisper",
            "base",
            Some("en".to_string()),
            false,
        ),
        "raw transcript",
    )
}

fn writing_result() -> crate::writing::WritingResult {
    crate::writing::WritingResult {
        usage_hits: vec![],
        raw_text: "raw transcript".into(),
        final_text: "formatted transcript".into(),
        output_language: "en".into(),
        mode: crate::ai::prompts::EnhancementPreset::CleanDictation,
        pre_polish_text: None,
        pre_edit_text: None,
        ai_applied: false,
        applied_operations: vec![],
        warnings: vec![],
        context_hint: None,
        stage_timings: crate::writing::WritingStageTimings::default(),
        polish_enabled: true,
        ai_execution: None,
        ai_error: None,
        polish_fallback_reason: None,
    }
}

#[test]
fn polish_fallback_metadata_is_content_free_and_includes_execution() {
    let mut writing = writing_result();
    writing.ai_execution = Some(crate::writing::AiExecutionMetadata {
        provider_id: "agy".into(),
        model_id: "gemini-helium-low".into(),
    });
    writing.ai_error = Some(AiProviderError::AgentCli(
        "raw subprocess echo of private dictated words".into(),
    ));
    writing.polish_fallback_reason = Some("cli_error".into());

    let metadata = build_writing_history_metadata(&transcription(), Some(&writing));
    assert_eq!(metadata["polish_fallback_reason"], "cli_error");
    assert_eq!(metadata["ai_provider"], "agy");
    assert_eq!(metadata["ai_model"], "gemini-helium-low");
    assert!(!metadata.to_string().contains("private dictated words"));
}

#[test]
fn polish_fallback_metadata_stays_absent_for_old_rows_and_applied_polish() {
    let writing = writing_result();
    let metadata = build_writing_history_metadata(&transcription(), Some(&writing));
    assert!(metadata.get("polish_fallback_reason").is_none());

    let mut applied = writing_result();
    applied.ai_applied = true;
    applied.polish_fallback_reason = Some("changed_content".into());
    let metadata = build_writing_history_metadata(&transcription(), Some(&applied));
    assert!(metadata.get("polish_fallback_reason").is_none());
}

#[test]
fn fallback_reason_codes_use_history_safe_canonical_names() {
    assert_eq!(
        crate::ai::polish::fallback_reason_code(&AiProviderError::AgentCli(
            "untrusted subprocess text".into()
        )),
        "cli_error"
    );
    assert_eq!(
        crate::ai::polish::fallback_reason_code(&AiProviderError::CliAuthRequired("agy login")),
        "cli_auth_required"
    );
    assert_eq!(
        crate::ai::polish::fallback_reason_code(&AiProviderError::OutputGuard(
            OutputGuardReason::Answered
        )),
        "answered"
    );
    assert_eq!(
        crate::ai::polish::fallback_reason_code(&AiProviderError::OutputGuard(
            OutputGuardReason::ChangedContent
        )),
        "changed_content"
    );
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
        pre_edit_text: None,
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
        polish_fallback_reason: None,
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
