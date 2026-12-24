use super::tests_shared::*;

#[test]
fn test_resolve_output_language_prefers_transcript_language() {
    let profile = WritingProfile {
        mode: EnhancementPreset::CleanDictation,
        final_text_language: FINAL_TEXT_LANGUAGE_SAME_AS_TRANSCRIPT.to_string(),
    };
    let transcription = make_result(
        "hola mundo",
        Some("es"),
        Some("es"),
        TranscriptionTask::Transcribe,
    );

    assert_eq!(resolve_output_language(&profile, &transcription), "es");
}

#[test]
fn test_output_language_transform_fallback_restores_transcript_language() {
    let mut warnings = Vec::new();
    let mut output_language = "fr".to_string();

    record_output_language_transform_fallback(
        &mut warnings,
        &mut output_language,
        Some("es"),
        "output_language_transform_failed",
        "AI formatting returned original text".to_string(),
    );

    assert_eq!(output_language, "es");
    assert_eq!(warnings.len(), 1);
    assert_eq!(warnings[0].code, "output_language_transform_failed");
}

#[test]
fn test_output_language_transform_fallback_unknown_transcript_language() {
    // Providers that omit transcript language still set an explicit target,
    // so `needs_output_language_transform` is true. When the transform does
    // not happen (AI returned unchanged text, or a snippet was preserved
    // literally) the requested target must NOT be reported: the output is
    // still in the (unknown) transcript language, represented by the
    // "same as transcript" sentinel. Regression for history/CLI reporting
    // the wrong language.
    let mut warnings = Vec::new();
    let mut output_language = "fr".to_string();

    record_output_language_transform_fallback(
        &mut warnings,
        &mut output_language,
        None,
        "snippet_literal_preserved",
        "Snippet preserved literally; output language was not transformed".to_string(),
    );

    assert_eq!(output_language, FINAL_TEXT_LANGUAGE_SAME_AS_TRANSCRIPT);
    assert_eq!(warnings.len(), 1);
    assert_eq!(warnings[0].code, "snippet_literal_preserved");
}

#[test]
fn test_resolve_output_language_falls_back_to_task_language() {
    let profile = WritingProfile {
        mode: EnhancementPreset::CleanDictation,
        final_text_language: FINAL_TEXT_LANGUAGE_SAME_AS_TRANSCRIPT.to_string(),
    };
    let transcription = make_result(
        "hello world",
        Some("es"),
        None,
        TranscriptionTask::TranslateToEnglish,
    );

    assert_eq!(resolve_output_language(&profile, &transcription), "en");
}

#[test]
fn test_app_formatting_rules_match_first_enabled_rule_and_skip_ai_when_disabled() {
    let settings = WritingSettings {
        app_formatting_rules: vec![
            AppFormattingRule {
                delivery_mode: crate::writing::AppDeliveryMode::Text,
                app_name: "slack".to_string(),
                preset: EnhancementPreset::Message,
                style_mode: None,
                enabled: true,
                press_enter: false,
            },
            AppFormattingRule {
                delivery_mode: crate::writing::AppDeliveryMode::Text,
                app_name: "slack".to_string(),
                preset: EnhancementPreset::PersonalDictation,
                style_mode: None,
                enabled: true,
                press_enter: false,
            },
        ],
        ..WritingSettings::default()
    };
    let active_app = ContextHint {
        app_name: Some("Slack Desktop".to_string()),
        ..Default::default()
    };

    assert_eq!(
        resolve_pipeline_config(
            &settings,
            EnhancementPreset::PersonalDictation,
            FINAL_TEXT_LANGUAGE_SAME_AS_TRANSCRIPT,
            Some(&active_app),
            PipelineAiState::from_validated_ai_enabled(true),
        )
        .preset,
        EnhancementPreset::Message
    );
    assert_eq!(
        resolve_pipeline_config(
            &settings,
            EnhancementPreset::Message,
            FINAL_TEXT_LANGUAGE_SAME_AS_TRANSCRIPT,
            Some(&active_app),
            PipelineAiState::from_validated_ai_enabled(false),
        )
        .preset,
        EnhancementPreset::PersonalDictation
    );
}

#[test]
fn test_app_formatting_rules_use_case_insensitive_substring_match() {
    let settings = WritingSettings {
        app_formatting_rules: vec![AppFormattingRule {
            delivery_mode: crate::writing::AppDeliveryMode::Text,
            app_name: "cursor".to_string(),
            preset: EnhancementPreset::Code,
            style_mode: None,
            enabled: true,
            press_enter: false,
        }],
        ..WritingSettings::default()
    };
    let active_app = ContextHint {
        app_name: Some("Cursor IDE".to_string()),
        ..Default::default()
    };

    assert_eq!(
        resolve_pipeline_config(
            &settings,
            EnhancementPreset::PersonalDictation,
            FINAL_TEXT_LANGUAGE_SAME_AS_TRANSCRIPT,
            Some(&active_app),
            PipelineAiState::from_validated_ai_enabled(true),
        )
        .preset,
        EnhancementPreset::Code
    );
}

#[test]
fn test_app_formatting_rules_skip_disabled_rules() {
    let settings = WritingSettings {
        app_formatting_rules: vec![
            AppFormattingRule {
                delivery_mode: crate::writing::AppDeliveryMode::Text,
                app_name: "slack".to_string(),
                preset: EnhancementPreset::Message,
                style_mode: None,
                enabled: false,
                press_enter: false,
            },
            AppFormattingRule {
                delivery_mode: crate::writing::AppDeliveryMode::Text,
                app_name: "mail".to_string(),
                preset: EnhancementPreset::Writing,
                style_mode: None,
                enabled: true,
                press_enter: false,
            },
        ],
        ..WritingSettings::default()
    };
    let active_app = ContextHint {
        app_name: Some("Slack Desktop".to_string()),
        ..Default::default()
    };

    assert_eq!(
        resolve_pipeline_config(
            &settings,
            EnhancementPreset::CleanDictation,
            FINAL_TEXT_LANGUAGE_SAME_AS_TRANSCRIPT,
            Some(&active_app),
            PipelineAiState::from_validated_ai_enabled(true),
        )
        .preset,
        EnhancementPreset::CleanDictation
    );
}

#[test]
fn test_resolve_pipeline_config_ai_disabled_is_personal_dictation() {
    let settings = WritingSettings {
        app_formatting_rules: vec![AppFormattingRule {
            delivery_mode: crate::writing::AppDeliveryMode::Text,
            app_name: "slack".to_string(),
            preset: EnhancementPreset::Message,
            style_mode: None,
            enabled: true,
            press_enter: false,
        }],
        ..WritingSettings::default()
    };
    let active_app = ContextHint {
        app_name: Some("Slack Desktop".to_string()),
        ..Default::default()
    };

    assert_eq!(
        resolve_pipeline_config(
            &settings,
            EnhancementPreset::Message,
            "fr",
            Some(&active_app),
            PipelineAiState::from_validated_ai_enabled(false),
        )
        .preset,
        EnhancementPreset::PersonalDictation
    );
}

#[test]
fn test_resolve_pipeline_config_app_rule_personal_dictation() {
    let settings = WritingSettings {
        app_formatting_rules: vec![AppFormattingRule {
            delivery_mode: crate::writing::AppDeliveryMode::Text,
            app_name: "notes".to_string(),
            preset: EnhancementPreset::PersonalDictation,
            style_mode: None,
            enabled: true,
            press_enter: false,
        }],
        ..WritingSettings::default()
    };
    let active_app = ContextHint {
        app_name: Some("Apple Notes".to_string()),
        ..Default::default()
    };

    assert_eq!(
        resolve_pipeline_config(
            &settings,
            EnhancementPreset::Message,
            "fr",
            Some(&active_app),
            PipelineAiState::from_validated_ai_enabled(true),
        )
        .preset,
        EnhancementPreset::PersonalDictation
    );
}

#[test]
fn test_resolve_pipeline_config_app_rule_message_overrides_global_personal() {
    let settings = WritingSettings {
        app_formatting_rules: vec![AppFormattingRule {
            delivery_mode: crate::writing::AppDeliveryMode::Text,
            app_name: "slack".to_string(),
            preset: EnhancementPreset::Message,
            style_mode: None,
            enabled: true,
            press_enter: false,
        }],
        ..WritingSettings::default()
    };
    let active_app = ContextHint {
        app_name: Some("Slack Desktop".to_string()),
        ..Default::default()
    };

    assert_eq!(
        resolve_pipeline_config(
            &settings,
            EnhancementPreset::PersonalDictation,
            "fr",
            Some(&active_app),
            PipelineAiState::from_validated_ai_enabled(true),
        )
        .preset,
        EnhancementPreset::Message
    );
    assert_ne!(
        resolve_pipeline_config(
            &settings,
            EnhancementPreset::PersonalDictation,
            "fr",
            Some(&active_app),
            PipelineAiState::from_validated_ai_enabled(true),
        )
        .preset,
        EnhancementPreset::PersonalDictation
    );
}

#[test]
fn test_resolve_pipeline_config_falls_back_to_global_without_active_app() {
    let settings = WritingSettings {
        app_formatting_rules: vec![AppFormattingRule {
            delivery_mode: crate::writing::AppDeliveryMode::Text,
            app_name: "slack".to_string(),
            preset: EnhancementPreset::Message,
            style_mode: None,
            enabled: true,
            press_enter: false,
        }],
        ..WritingSettings::default()
    };

    assert_eq!(
        resolve_pipeline_config(
            &settings,
            EnhancementPreset::PersonalDictation,
            "fr",
            None,
            PipelineAiState::from_validated_ai_enabled(true),
        )
        .preset,
        EnhancementPreset::PersonalDictation
    );
}
#[test]
fn test_category_hint_none_when_explicit_app_rule_matches() {
    let settings = WritingSettings {
        app_formatting_rules: vec![AppFormattingRule {
            delivery_mode: crate::writing::AppDeliveryMode::Text,
            app_name: "slack".to_string(),
            preset: EnhancementPreset::Message,
            style_mode: None,
            enabled: true,
            press_enter: false,
        }],
        ..WritingSettings::default()
    };
    let active_app = ContextHint {
        app_name: Some("Slack Desktop".to_string()),
        ..Default::default()
    };
    let effective = resolve_pipeline_config(
        &settings,
        EnhancementPreset::PersonalDictation,
        FINAL_TEXT_LANGUAGE_SAME_AS_TRANSCRIPT,
        Some(&active_app),
        PipelineAiState::from_validated_ai_enabled(true),
    );
    assert_eq!(effective.preset, EnhancementPreset::Message);
    assert_eq!(
        effective.category_hint, None,
        "explicit rule must suppress category hint"
    );
}

#[test]
fn test_category_hint_none_when_explicit_rule_matches_without_ai() {
    // FIX 1 regression: suppression must key off the raw rule match, not
    // the AI-filtered preset. With AI unavailable the rule's preset is
    // filtered out, but an explicit rule still suppresses the nudge.
    let settings = WritingSettings {
        app_formatting_rules: vec![AppFormattingRule {
            delivery_mode: crate::writing::AppDeliveryMode::Text,
            app_name: "slack".to_string(),
            preset: EnhancementPreset::Message,
            style_mode: None,
            enabled: true,
            press_enter: false,
        }],
        ..WritingSettings::default()
    };
    let active_app = ContextHint {
        app_name: Some("Slack Desktop".to_string()),
        ..Default::default()
    };
    let effective = resolve_pipeline_config(
        &settings,
        EnhancementPreset::PersonalDictation,
        FINAL_TEXT_LANGUAGE_SAME_AS_TRANSCRIPT,
        Some(&active_app),
        PipelineAiState::from_validated_ai_enabled(false),
    );
    assert!(
        !effective.ai_effective,
        "AI must be ineffective in this scenario"
    );
    assert_eq!(
        effective.preset,
        EnhancementPreset::PersonalDictation,
        "AI-requiring rule preset falls back to global when AI unavailable"
    );
    assert_eq!(
        effective.category_hint, None,
        "explicit rule must suppress category hint even when AI unavailable"
    );
}

#[test]
fn test_category_hint_is_resolved_without_ai_when_app_context_exists() {
    let settings = WritingSettings::default();
    let active_app = ContextHint {
        app_name: Some("Slack Desktop".to_string()),
        ..Default::default()
    };
    let effective = resolve_pipeline_config(
        &settings,
        EnhancementPreset::PersonalDictation,
        FINAL_TEXT_LANGUAGE_SAME_AS_TRANSCRIPT,
        Some(&active_app),
        PipelineAiState::from_validated_ai_enabled(false),
    );
    assert_eq!(effective.preset, EnhancementPreset::PersonalDictation);
    assert_eq!(
        effective.category_hint,
        Some(crate::writing::AppCategory::Chat)
    );
}
