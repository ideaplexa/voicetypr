//! History keeps the words a voice command deleted under its own key.

use super::{build_transcription_job, build_writing_history_metadata};

/// Runs the deterministic stages with voice commands on, then builds the History
/// row's metadata as a take with Polish output `polished` (or none) would.
fn voice_edit_metadata(said: &str, polished: Option<&str>) -> (String, serde_json::Value) {
    let settings = crate::writing::WritingSettings {
        editing_commands: true,
        ..Default::default()
    };
    let (library, pre_edit_text) = crate::writing::run_deterministic_stages_with_pre_edit(
        said,
        false,
        Some("en"),
        &settings,
        &mut Vec::new(),
    );
    let transcription = crate::transcription::TranscriptionResult::new(
        &build_transcription_job(
            crate::transcription::TranscriptionSource::DesktopRecording,
            "whisper",
            "base",
            Some("en".to_string()),
            false,
        ),
        said,
    );
    let final_text = polished.map_or_else(|| library.text.clone(), str::to_string);
    let writing_result = crate::writing::WritingResult {
        usage_hits: vec![],
        raw_text: said.to_string(),
        final_text: final_text.clone(),
        output_language: "en".to_string(),
        mode: crate::ai::prompts::EnhancementPreset::CleanDictation,
        pre_polish_text: None,
        pre_edit_text,
        ai_applied: polished.is_some(),
        applied_operations: vec![],
        warnings: vec![],
        context_hint: None,
        stage_timings: crate::writing::WritingStageTimings::default(),
        polish_enabled: polished.is_some(),
        ai_execution: None,
        ai_error: None,
        polish_fallback_reason: None,
    };
    let metadata = build_writing_history_metadata(&transcription, Some(&writing_result));
    (final_text, metadata)
}

#[test]
fn voice_deletion_without_polish_keeps_the_pre_edit_text_and_is_not_polished() {
    for said in [
        "send the draft to Alex scratch that send it to Sam",
        "hello world delete last word",
        "first point is speed. delete last sentence",
    ] {
        let (_, metadata) = voice_edit_metadata(said, None);
        assert_eq!(metadata["pre_edit_text"], said);
        assert!(metadata.get("original_text").is_none());
    }
}

#[test]
fn line_breaks_and_literal_escapes_keep_no_pre_edit_text() {
    for said in [
        "line one new line line two",
        "para one new paragraph para two",
        "he said literal scratch that",
    ] {
        let (final_text, metadata) = voice_edit_metadata(said, None);
        assert_ne!(final_text, said, "the command should have run");
        assert!(metadata.get("pre_edit_text").is_none(), "{said}");
    }
}

#[test]
fn polished_take_stores_only_the_original_text() {
    let said = "hello world delete last word";
    let (_, metadata) = voice_edit_metadata(said, Some("Hello."));
    assert_eq!(metadata["original_text"], said);
    assert!(metadata.get("pre_edit_text").is_none());
}

#[test]
fn failed_or_skipped_polish_keeps_the_pre_edit_text() {
    // Both reach History as `ai_applied: false`, like Polish off.
    let said = "hello world delete last word";
    let (final_text, metadata) = voice_edit_metadata(said, None);
    assert_eq!(final_text, "hello");
    assert_eq!(metadata["ai_applied"], false);
    assert_eq!(metadata["pre_edit_text"], said);
}

#[test]
fn fully_scratched_take_keeps_the_pre_edit_text() {
    let said = "first point is speed. delete last sentence";
    let (final_text, metadata) = voice_edit_metadata(said, None);
    assert_eq!(final_text, "");
    assert_eq!(metadata["pre_edit_text"], said);
}
