use voicetypr_core::app_category;
pub(crate) use voicetypr_core::app_rules;
pub(crate) use voicetypr_core::browser_site;
#[cfg(test)]
mod browser_site_tests;
pub(crate) mod clipboard_transaction;
use voicetypr_core::corrections;
#[cfg(test)]
mod edge_case_bank_tests;
mod format;
mod indic;
mod library_rules;
#[cfg(test)]
mod multilingual_tests;
mod pipeline;
#[cfg(test)]
mod protected_terms_tests;
mod settings;
mod snippets;
pub(crate) mod terminal_agents;
#[cfg(not(target_os = "macos"))]
pub(crate) use pipeline::capture_app_with_pid;
pub(crate) use pipeline::DestinationProfile;
#[cfg(test)]
pub(crate) use pipeline::RuleGuidance;
pub use terminal_agents::PolishDestination;
use voicetypr_core::spoken_punctuation;
pub(crate) mod tone;
mod vocabulary;
pub(crate) mod vocabulary_scope;
#[cfg(test)]
mod vocabulary_scope_tests;
pub(crate) mod vocabulary_usage;
pub(crate) use vocabulary::SPOKEN_FORM;
use voicetypr_core::voice_commands;

#[allow(unused_imports)]
pub use app_category::{category_label, category_prompt_hint, classify, AppCategory};
#[allow(unused_imports)]
pub use pipeline::{
    capture_active_app_context, job_pipeline_config, process_transcription,
    process_transcription_at, process_transcription_with_overrides, resolve_pipeline_config,
    EffectiveConfig, PipelineAiState, WritingPipelineOverrides,
};
pub(crate) use settings::WritingSettingsCache;
#[allow(unused_imports)]
pub use settings::{
    load_writing_settings, load_writing_settings_arc, sanitize_writing_settings,
    save_writing_settings, AgentNote, AgentNoteFrequency, AiExecutionMetadata, AppDeliveryMode,
    AppFormattingRule, AppRuleStyleMode, AppliedWritingOperation, ContextHint, CustomWord, Snippet,
    TermScope, TermSource, TextReplacementRule, WritingError, WritingOperationKind, WritingProfile,
    WritingResult, WritingSettings, WritingStageTimings, WritingWarning, DEFAULT_AGENT_NOTE,
};
pub(crate) use vocabulary::{cloud_prompt, effective_vocabulary_terms};
#[allow(unused_imports)]
pub use vocabulary::{
    compile_assemblyai_rest_keyterms, compile_assemblyai_ws_keyterms, compile_context_for_target,
    compile_deepgram_keyterms, compile_openai_keywords, compile_parakeet_custom_vocabulary,
    compile_soniox_context, compile_whisper_initial_prompt_for_settings,
    parakeet_vocabulary_for_model, parakeet_vocabulary_for_request, with_whisper_style_hint,
    ProviderContextCapabilities, ProviderContextTarget, SonioxContext, SonioxContextField,
    WHISPER_STYLE_HINT,
};

pub(crate) use corrections::{corrected_words, CorrectedWord};
#[allow(unused_imports)]
pub(crate) use format::{
    apply_editing_commands, format_for_transcription, protected_terms, should_run_format_stage,
    FormatStageSettings,
};
#[allow(unused_imports)]
pub(crate) use library_rules::{
    apply_final_restoration_guard, apply_library_rules, sanitize_transcript, LibraryRulesResult,
};
#[cfg(test)]
pub(crate) use pipeline::run_deterministic_stages_with_pre_edit;
pub(crate) use pipeline::{
    apply_live_editing_stages, effective_transcript_language, run_deterministic_stages,
};
#[allow(unused_imports)]
pub(crate) use pipeline::{
    has_matching_app_formatting_rule, job_pipeline_config_with_overrides, language_scope_matches,
    matching_app_formatting_rule, normalize_language_scope, polish_enabled,
    process_diarized_transcription_at, process_upload_transcription_at,
    smart_formatting_ai_context, take_app,
};
pub(crate) use spoken_punctuation::apply_spoken_punctuation;
pub use spoken_punctuation::{spoken_punctuation_reference, SpokenPunctuationLanguage};
pub(crate) use voice_commands::{classify_utterance, Utterance, VoiceCommand};
