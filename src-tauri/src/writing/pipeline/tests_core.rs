use super::tests_shared::*;

#[test]
fn translation_fixtures_reach_the_production_prompt_without_invented_language() {
    for case in crate::ai::translation_fixtures::fixtures() {
        let mut transcription = make_result(
            case.input,
            case.language,
            case.language,
            TranscriptionTask::Transcribe,
        );
        transcription.engine = case.engine.into();
        let profile = WritingProfile {
            mode: EnhancementPreset::CleanDictation,
            final_text_language: case
                .target
                .unwrap_or(FINAL_TEXT_LANGUAGE_SAME_AS_TRANSCRIPT)
                .into(),
        };
        let source = effective_transcript_language(&transcription);
        let intent =
            TranslationIntent::resolve(source.as_deref(), Some(&profile.final_text_language));
        assert_eq!(
            intent, case.expected,
            "{} {} {}",
            case.id, case.engine, case.flags
        );
        let output_language = resolve_output_language(&profile, &transcription);
        if source.is_none() && present_language(case.target).is_none() {
            assert_eq!(
                output_language, FINAL_TEXT_LANGUAGE_SAME_AS_TRANSCRIPT,
                "{}",
                case.id
            );
        }
        let prompt = crate::ai::polish::assemble_prompt(
            &crate::ai::EnhancementOptions {
                preset: profile.mode,
            },
            intent.target(),
            source.as_deref(),
            None,
            None,
            false,
        );
        assert_eq!(
            prompt.contains("translate it into"),
            intent.target().is_some(),
            "{}",
            case.id
        );
        if source.is_none() && intent == TranslationIntent::Preserve {
            assert!(!prompt.contains("English"), "{}", case.id);
        }
    }
    for language in ["", " \t "] {
        let transcription = make_result(
            "Bonjour.",
            Some("fr-CA"),
            Some(language),
            TranscriptionTask::Transcribe,
        );
        assert_eq!(
            effective_transcript_language(&transcription).as_deref(),
            Some("fr-CA")
        );
        let mut output_language = "fr".to_string();
        record_output_language_transform_fallback(
            &mut Vec::new(),
            &mut output_language,
            Some(language),
            "fixture",
            "fixture".into(),
        );
        assert_eq!(output_language, FINAL_TEXT_LANGUAGE_SAME_AS_TRANSCRIPT);
    }
}

#[test]
fn dictionary_scopes_match_regional_transcripts_by_base() {
    for language in ["de", "de-AT", "de-CH", "de_DE", " DE-at "] {
        assert_eq!(
            normalize_language_scope(Some(language)).as_deref(),
            Some("de")
        );
        assert!(language_scope_matches(Some("de"), Some(language)));
        assert!(language_scope_matches(Some("de-AT"), Some(language)));
        assert!(!language_scope_matches(Some("en"), Some(language)));
    }
    assert!(language_scope_matches(Some("en"), Some("en-GB")));
    assert!(language_scope_matches(Some("es"), Some("es-419")));
    assert!(language_scope_matches(None, None));
    assert!(!language_scope_matches(Some("de"), None));
    assert!(!language_scope_matches(Some("invalid"), Some("invalid")));
    for value in [
        "d",
        "auto",
        "de-",
        "de-AT-extra",
        "de_AT_extra",
        "de-A",
        "de-1234",
        "de-äö",
        "en-1A",
        "zz-US",
        "zh-Hant",
    ] {
        assert!(supported_language_base(value).is_none(), "{value}");
    }
}

#[test]
fn fresh_install_removes_english_fillers() {
    let dir = tempfile::tempdir().unwrap();
    let (_app, store) = settings_store(dir.path());
    let remove_fillers = crate::commands::settings::transcript_remove_fillers(&store);
    assert!(remove_fillers);
    assert_eq!(
        format_with_fillers("um so we we need the report by friday", remove_fillers),
        "So we need the report by friday"
    );
}

#[test]
fn stored_false_is_respected_after_default_flip() {
    let dir = tempfile::tempdir().unwrap();
    let (_app, store) = settings_store(dir.path());
    store.set("transcript_remove_fillers", serde_json::json!(false));
    store.save().unwrap();
    drop(store);
    let (_app, reopened) = settings_store(dir.path());
    let remove_fillers = crate::commands::settings::transcript_remove_fillers(&reopened);
    assert!(!remove_fillers);
    assert_eq!(
        format_with_fillers("um so we we need the report by friday", remove_fillers),
        "Um so we we need the report by friday"
    );
}

#[test]
fn guard_reject_returns_formatted_take() {
    let library = "um so we we need the report by friday";
    let formatted = format_with_fillers(library, true);
    assert_ne!(formatted, library);
    let outcome = resolve_smart_formatting_outcome(
        Err(attempt_error(AiProviderError::OutputGuard(
            crate::ai::output_guard::OutputGuardReason::ChangedContent,
        ))),
        &formatted,
        false,
        Some("en"),
        "en",
        &mut Vec::new(),
    )
    .unwrap();
    assert_eq!(outcome.text, "So we need the report by friday");
    assert!(matches!(
        outcome.error,
        Some(AiProviderError::OutputGuard(_))
    ));
}

#[test]
fn beta5_residual_grammatical_in_doubles_survive_pipeline_stages() {
    for input in [
        "Come in in the morning.",
        "Log in in settings.",
        "Plug it in in the kitchen.",
    ] {
        assert_eq!(deterministic_output(&english_result(input)), input);
    }
}

#[test]
fn beta5_residual_cutoffs_require_prose_restart_boundaries() {
    for (input, expected) in [
        ("Compare A- A+ grades.", "Compare A- A+ grades."),
        (
            "Keep a- /abc and b- b_ tokens.",
            "Keep a- /abc and b- b_ tokens.",
        ),
        ("I- I think th- the plan works.", "I think the plan works."),
    ] {
        assert_eq!(deterministic_output(&english_result(input)), expected);
    }
}

#[test]
fn beta5_residual_filler_units_keep_unicode_quantities() {
    for input in [
        "Use a 10 um filter.",
        "Use a ½ mm shim.",
        "Use a ٢ um filter.",
        "Use mm ½ and um ٢ units.",
        "Use a 10 mm bolt.",
    ] {
        assert_eq!(deterministic_output(&english_result(input)), input);
    }
    assert_eq!(
        deterministic_output(&english_result("Um, I um need a filter.")),
        "I need a filter."
    );
}

#[test]
fn beta5_residual_fenced_code_is_verbatim_between_formatted_prose() {
    let input = "before  code .\n  ```sh  \necho i\n  um  the the .  \n```\nthen  i go .";
    let expected = "Before code.\n  ```sh  \necho i\n  um  the the .  \n```\nthen I go.";
    assert_eq!(deterministic_output(&english_result(input)), expected);
    let unclosed = "before .\n````sh\necho  i\n```\necho  i";
    let expected = "Before.\n````sh\necho  i\n```\necho  i";
    assert_eq!(deterministic_output(&english_result(unclosed)), expected);
}

#[test]
fn beta5_residual_hint_sentence_without_prompt_provenance_is_speech() {
    let text = format!("{} Send it now.", super::super::WHISPER_STYLE_HINT);
    for engine in [
        "parakeet",
        "soniox",
        "deepgram",
        "openai",
        "groq",
        "cohere",
        "gemini",
        "muse",
        "assemblyai",
        "remote",
        "whisper",
    ] {
        let mut transcription = english_result(&text);
        transcription.engine = engine.to_string();
        assert_eq!(
            deterministic_output(&transcription),
            text,
            "engine: {engine}"
        );
    }
    let mut echoed = english_result(&text);
    echoed.whisper_style_hint_sent = true;
    assert_eq!(deterministic_output(&echoed), "Send it now.");
}

#[test]
fn cli_error_content_stays_out_of_warnings_and_translation_details() {
    let cli_error = AiProviderError::AgentCli("failed: CANARY-TRANSCRIPT-123".to_string());
    let mut warnings = Vec::new();
    let outcome = resolve_smart_formatting_outcome(
        Err(attempt_error(cli_error.clone())),
        "library text",
        false,
        Some("en"),
        "en",
        &mut warnings,
    )
    .unwrap();
    assert_eq!(outcome.error, Some(cli_error.clone()));
    assert_eq!(
        warnings[0].message,
        "AI formatting failed (agent CLI error); used deterministic text instead"
    );
    assert!(!serde_json::to_string(&warnings)
        .unwrap()
        .contains("CANARY-TRANSCRIPT-123"));

    let error = resolve_smart_formatting_outcome(
        Err(attempt_error(cli_error)),
        "library text",
        true,
        Some("en"),
        "fr",
        &mut Vec::new(),
    )
    .unwrap_err();
    assert!(!error.to_string().contains("CANARY-TRANSCRIPT-123"));
    let WritingError::TranslationFailed { detail, .. } = error else {
        panic!("expected translation failure");
    };
    assert_eq!(detail, "agent CLI error");
}

#[test]
fn test_resolve_smart_formatting_outcome_preserves_success() {
    let mut warnings = Vec::new();
    let output_language = "en".to_string();
    let execution = AiExecutionMetadata {
        provider_id: "provider".to_string(),
        model_id: "model".to_string(),
    };
    let outcome = resolve_smart_formatting_outcome(
        Ok(("formatted".to_string(), 123, execution.clone())),
        "library",
        false,
        None,
        &output_language,
        &mut warnings,
    )
    .unwrap();

    assert_eq!(outcome.text, "formatted");
    assert_eq!(outcome.error, None);
    assert_eq!(outcome.duration_ms, Some(123));
    assert_eq!(outcome.execution, Some(execution));
    assert!(warnings.is_empty());
}

#[test]
fn test_resolve_smart_formatting_outcome_falls_back_when_translation_required() {
    let mut warnings = Vec::new();
    let output_language = "fr".to_string();
    let error = resolve_smart_formatting_outcome(
        Err(attempt_error(AiProviderError::Network)),
        "library",
        true,
        Some("en"),
        &output_language,
        &mut warnings,
    )
    .unwrap_err();

    match error {
        WritingError::TranslationFailed {
            target_language,
            detail,
        } => {
            assert_eq!(target_language, "fr");
            assert_eq!(detail, "network error");
        }
        WritingError::OutputLanguageRequiresAi | WritingError::Config(_) => {
            panic!("expected translation failure")
        }
    }
    assert_eq!(output_language, "fr");
    assert!(warnings.is_empty());
}

#[test]
fn test_resolve_smart_formatting_outcome_falls_back_without_translation() {
    let mut warnings = Vec::new();
    let output_language = "en".to_string();
    let outcome = resolve_smart_formatting_outcome(
        Err(attempt_error(AiProviderError::Timeout)),
        "library text",
        false,
        None,
        &output_language,
        &mut warnings,
    )
    .unwrap();

    assert_eq!(outcome.text, "library text");
    assert_eq!(outcome.error, Some(AiProviderError::Timeout));
    assert_eq!(outcome.duration_ms, None);
    assert_eq!(
        outcome.execution,
        Some(AiExecutionMetadata {
            provider_id: "openai".to_string(),
            model_id: "gpt-6-luna".to_string(),
        })
    );
    assert_eq!(warnings.len(), 1);
    assert_eq!(warnings[0].code, "ai_formatting_failed");
    assert!(warnings[0].message.contains("timed out"));
}

#[test]
fn scratch_that_reads_the_same_with_polish_off_and_on() {
    let said = "send the draft to Alex scratch that send it to Sam";
    let take = english_result(said);
    let settings = WritingSettings {
        editing_commands: true,
        ..WritingSettings::default()
    };
    let mut operations = Vec::new();
    // The one text both branches start from.
    let library = crate::writing::run_deterministic_stages(
        &take.raw_text,
        false,
        Some("en"),
        &settings,
        &mut operations,
    );
    // Polish on: this is the request text, and the text a rejected reply falls back from.
    assert_eq!(library.text, "send it to Sam");
    assert!(operations
        .iter()
        .any(|op| op.detail == "Applied editing commands"));
    // Polish off (and Polish failed): the format stage on that same text.
    assert_eq!(format_with_fillers(&library.text, true), "Send it to Sam");

    let off = crate::writing::run_deterministic_stages(
        &take.raw_text,
        false,
        Some("en"),
        &WritingSettings::default(),
        &mut Vec::new(),
    );
    assert_eq!(off.text, said);
}
