pub(super) use super::config::{
    apply_pipeline_overrides, effective_transcript_language, job_app, language_scope_matches,
    normalize_language_scope, resolve_output_language, resolve_pipeline_config,
    supported_language_base, EffectiveConfig, PipelineAiState, WritingPipelineOverrides,
};
pub(super) use super::orchestration::desktop_local_route;
pub(super) use super::polish::{
    record_output_language_transform_fallback, resolve_smart_formatting_outcome,
};
pub(super) use super::telemetry::{classify_ai_formatting_outcome, AiFormattingOutcome};
pub(super) use super::{app_and_config, config_for_job, PipelineConfigInputs};
pub(super) use crate::ai::error::AiProviderError;
pub(super) use crate::ai::language_intent::{present_language, TranslationIntent};
pub(super) use crate::ai::prompts::EnhancementPreset;
pub(super) use crate::commands::settings::FINAL_TEXT_LANGUAGE_SAME_AS_TRANSCRIPT;
pub(super) use crate::recording::take::TakeId;
pub(super) use crate::transcription::{
    TranscriptionJob, TranscriptionResult, TranscriptionSource, TranscriptionTask,
};
pub(super) use crate::writing::{
    apply_final_restoration_guard, apply_library_rules, classify, format_for_transcription,
    protected_terms, sanitize_transcript, AiExecutionMetadata, AppFormattingRule, ContextHint,
    FormatStageSettings, WritingError, WritingProfile, WritingSettings,
};

pub(super) fn make_result(
    raw_text: &str,
    spoken_language: Option<&str>,
    transcript_language: Option<&str>,
    task: TranscriptionTask,
) -> TranscriptionResult {
    let job = TranscriptionJob {
        source: TranscriptionSource::DesktopRecording,
        engine: "whisper".to_string(),
        model: "base".to_string(),
        spoken_language: spoken_language.map(str::to_string),
        task,
    };
    TranscriptionResult::new(&job, raw_text.to_string())
        .with_transcript_language(transcript_language.map(str::to_string))
}
pub(super) fn attempt_error(error: AiProviderError) -> crate::commands::ai::AiPolishAttemptError {
    crate::commands::ai::AiPolishAttemptError {
        error,
        provider_id: "openai".to_string(),
        model_id: "gpt-6-luna".to_string(),
    }
}

// AppHandle here uses the native Wry runtime, so a MockRuntime handle cannot
// call process_transcription. Exercise its real deterministic stages in order.
pub(super) fn deterministic_output(transcription: &TranscriptionResult) -> String {
    let settings = WritingSettings::default();
    let cleaned = sanitize_transcript(
        &transcription.raw_text,
        transcription.whisper_style_hint_sent,
    );
    let library = apply_library_rules(
        &cleaned,
        &settings,
        transcription.transcript_language.as_deref(),
        &mut Vec::new(),
    );
    let formatted = format_for_transcription(
        &library.text,
        transcription,
        transcription.transcript_language.as_deref(),
        FormatStageSettings {
            paragraphs: true,
            remove_fillers: true,
            ..FormatStageSettings::default()
        },
        &protected_terms(&settings, transcription.transcript_language.as_deref()),
    );
    let text = formatted.unwrap_or(library.text);
    apply_final_restoration_guard(&text, &library.provenance, library.literal_locked, false).0
}

pub(super) fn english_result(text: &str) -> TranscriptionResult {
    make_result(text, Some("en"), Some("en"), TranscriptionTask::Transcribe)
}

pub(super) fn settings_store(
    dir: &std::path::Path,
) -> (
    tauri::App<tauri::test::MockRuntime>,
    std::sync::Arc<tauri_plugin_store::Store<tauri::test::MockRuntime>>,
) {
    let app = tauri::test::mock_builder()
        .plugin(tauri_plugin_store::Builder::default().build())
        .build(tauri::test::mock_context(tauri::test::noop_assets()))
        .unwrap();
    let store = tauri_plugin_store::StoreBuilder::new(app.handle(), dir.join("settings"))
        .build()
        .unwrap();
    (app, store)
}

pub(super) fn format_with_fillers(text: &str, remove_fillers: bool) -> String {
    let take = english_result(text);
    format_for_transcription(
        text,
        &take,
        Some("en"),
        FormatStageSettings {
            paragraphs: true,
            remove_fillers,
            ..FormatStageSettings::default()
        },
        &[],
    )
    .unwrap_or_else(|| text.to_string())
}
