use super::tests_shared::*;

#[test]
fn test_app_rule_message_overrides_global_personal_for_effective_mode() {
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
    let global_preset = EnhancementPreset::PersonalDictation;
    let effective = resolve_pipeline_config(
        &settings,
        global_preset,
        FINAL_TEXT_LANGUAGE_SAME_AS_TRANSCRIPT,
        Some(&active_app),
        PipelineAiState::from_validated_ai_enabled(true),
    );

    assert_eq!(effective.preset, EnhancementPreset::Message);
    assert!(effective.preset.requires_ai_formatting());
}

#[test]
fn legacy_builtin_flag_cannot_enable_polish_or_translation() {
    let effective = resolve_pipeline_config(
        &WritingSettings::default(),
        EnhancementPreset::CleanDictation,
        "de",
        None,
        PipelineAiState {
            stored_ai_enabled: false,
            has_model_and_key: false,
            builtin_polish: true,
            local_light_ready: false,
        },
    );
    assert!(!effective.ai_effective);
    assert!(!effective.builtin_polish);
    assert!(!effective.polishes());
    assert_eq!(effective.preset, EnhancementPreset::PersonalDictation);
    assert_eq!(
        effective.final_text_language,
        FINAL_TEXT_LANGUAGE_SAME_AS_TRANSCRIPT
    );
}

#[test]
fn own_provider_wins_over_built_in_polish() {
    let effective = resolve_pipeline_config(
        &WritingSettings::default(),
        EnhancementPreset::Writing,
        "de",
        None,
        PipelineAiState {
            stored_ai_enabled: true,
            has_model_and_key: true,
            builtin_polish: true,
            local_light_ready: false,
        },
    );
    assert!(effective.ai_effective);
    assert!(!effective.builtin_polish);
    assert_eq!(effective.final_text_language, "de");
}

#[test]
fn writing_pipeline_overrides_force_every_polish_path_off() {
    let mut inputs = PipelineConfigInputs {
        global_preset: EnhancementPreset::Writing,
        final_text_language: "de".to_string(),
        ai_state: PipelineAiState {
            stored_ai_enabled: true,
            has_model_and_key: true,
            builtin_polish: true,
            local_light_ready: false,
        },
    };
    let overrides = WritingPipelineOverrides {
        settings: None,
        force_ai_off: true,
    };
    apply_pipeline_overrides(&mut inputs, Some(&overrides));
    assert!(!inputs.ai_state.stored_ai_enabled);
    assert!(!inputs.ai_state.has_model_and_key);
    assert!(!inputs.ai_state.builtin_polish);

    let effective = resolve_pipeline_config(
        &WritingSettings::default(),
        inputs.global_preset,
        inputs.final_text_language,
        None,
        inputs.ai_state,
    );
    assert!(!effective.ai_effective);
    assert!(!effective.builtin_polish);
    assert_eq!(effective.preset, EnhancementPreset::PersonalDictation);
    assert_eq!(
        effective.final_text_language,
        FINAL_TEXT_LANGUAGE_SAME_AS_TRANSCRIPT
    );
}

#[test]
fn without_built_in_polish_or_a_provider_the_engine_text_is_kept() {
    let effective = resolve_pipeline_config(
        &WritingSettings::default(),
        EnhancementPreset::CleanDictation,
        FINAL_TEXT_LANGUAGE_SAME_AS_TRANSCRIPT,
        None,
        PipelineAiState {
            stored_ai_enabled: false,
            has_model_and_key: false,
            builtin_polish: false,
            local_light_ready: false,
        },
    );
    assert!(!effective.ai_effective);
    assert_eq!(effective.preset, EnhancementPreset::PersonalDictation);
}

#[test]
fn local_light_preserves_only_same_language_clean_dictation() {
    let state = PipelineAiState {
        stored_ai_enabled: false,
        has_model_and_key: false,
        builtin_polish: false,
        local_light_ready: true,
    };
    let effective = resolve_pipeline_config(
        &WritingSettings::default(),
        EnhancementPreset::CleanDictation,
        FINAL_TEXT_LANGUAGE_SAME_AS_TRANSCRIPT,
        None,
        state,
    );
    assert!(!effective.ai_effective);
    assert!(!effective.builtin_polish);
    assert!(effective.local_light_ready);
    assert!(effective.polishes());
    assert_eq!(effective.preset, EnhancementPreset::CleanDictation);
    assert!(crate::local_polish::labs::local_selected(
        crate::local_polish::labs::Selection {
            flag: true,
            desktop: true,
            byok: effective.ai_effective,
            installed: effective.local_light_ready,
            preset: effective.preset,
            translate: false,
            keep_words: false,
        }
    ));

    for (preset, language) in [
        (
            EnhancementPreset::Writing,
            FINAL_TEXT_LANGUAGE_SAME_AS_TRANSCRIPT,
        ),
        (EnhancementPreset::CleanDictation, "de"),
    ] {
        let effective =
            resolve_pipeline_config(&WritingSettings::default(), preset, language, None, state);
        assert_eq!(effective.preset, EnhancementPreset::PersonalDictation);
        assert!(!effective.local_light_ready);
        assert!(!effective.polishes());
    }
}

#[test]
fn standalone_local_light_never_dispatches_for_explicit_personal_dictation() {
    let effective = resolve_pipeline_config(
        &WritingSettings::default(),
        EnhancementPreset::PersonalDictation,
        FINAL_TEXT_LANGUAGE_SAME_AS_TRANSCRIPT,
        None,
        PipelineAiState {
            stored_ai_enabled: false,
            has_model_and_key: false,
            builtin_polish: false,
            local_light_ready: true,
        },
    );
    assert_eq!(effective.preset, EnhancementPreset::PersonalDictation);
    assert!(!effective.local_light_ready);
    assert!(!effective.polishes());
    assert!(!crate::local_polish::labs::local_selected(
        crate::local_polish::labs::Selection {
            flag: true,
            desktop: true,
            byok: effective.ai_effective,
            installed: true,
            preset: effective.preset,
            translate: false,
            keep_words: false,
        }
    ));
}

#[test]
#[serial_test::serial(headless_arm)]
fn desktop_local_route_excludes_headless_dictation_takes() {
    let armed = crate::recording::headless::arm(crate::recording::headless::Spec {
        feed: crate::audio::file_feed::FileFeed::new(Vec::new()),
        engine: None,
        model: None,
        stall_ms: None,
        faults: crate::recording::headless::Faults::default(),
        persist: false,
    })
    .unwrap();
    let generation = u64::MAX - 41;
    crate::recording::headless::bind(generation);
    assert!(crate::recording::headless::is(generation));
    assert!(!desktop_local_route(
        true,
        Some(TakeId::new(generation)),
        TranscriptionSource::DesktopRecording,
        generation,
    ));
    assert!(desktop_local_route(
        true,
        Some(TakeId::new(generation + 1)),
        TranscriptionSource::DesktopRecording,
        generation + 1,
    ));
    assert!(!desktop_local_route(
        true,
        None,
        TranscriptionSource::DesktopRecording,
        generation + 1,
    ));
    assert!(!desktop_local_route(
        true,
        Some(TakeId::new(generation + 1)),
        TranscriptionSource::AudioFile,
        generation + 1,
    ));
    crate::recording::headless::finish(generation);
    drop(armed);
}

#[test]
fn ai_formatting_outcome_explains_each_decision_path() {
    assert_eq!(
        classify_ai_formatting_outcome(
            false,
            EnhancementPreset::PersonalDictation,
            false,
            false,
            false,
            false,
        ),
        AiFormattingOutcome::Disabled
    );
    assert_eq!(
        classify_ai_formatting_outcome(
            true,
            EnhancementPreset::PersonalDictation,
            false,
            false,
            false,
            false,
        ),
        AiFormattingOutcome::ModeSkipped
    );
    assert_eq!(
        classify_ai_formatting_outcome(
            true,
            EnhancementPreset::CleanDictation,
            true,
            false,
            false,
            false,
        ),
        AiFormattingOutcome::LiteralPreserved
    );
    assert_eq!(
        classify_ai_formatting_outcome(
            true,
            EnhancementPreset::CleanDictation,
            false,
            true,
            false,
            false,
        ),
        AiFormattingOutcome::Applied
    );
    assert_eq!(
        classify_ai_formatting_outcome(
            true,
            EnhancementPreset::CleanDictation,
            false,
            false,
            false,
            false,
        ),
        AiFormattingOutcome::Unchanged
    );
    assert_eq!(
        classify_ai_formatting_outcome(
            true,
            EnhancementPreset::CleanDictation,
            false,
            false,
            false,
            true,
        ),
        AiFormattingOutcome::Fallback
    );
    assert_eq!(
        classify_ai_formatting_outcome(
            true,
            EnhancementPreset::CleanDictation,
            false,
            false,
            true,
            false,
        ),
        AiFormattingOutcome::Fallback
    );
}
