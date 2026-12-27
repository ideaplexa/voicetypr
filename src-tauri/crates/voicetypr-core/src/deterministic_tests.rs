use super::*;
use crate::indic::{IndicNumerals, IndicOutputRule, IndicPunctuation, IndicScript};

fn input(raw_text: &str) -> DeterministicInput {
    DeterministicInput {
        raw_text: raw_text.to_string(),
        transcript_language: Some("en".to_string()),
        ..DeterministicInput::default()
    }
}

fn bengali_native_settings() -> IndicOutputSettings {
    IndicOutputSettings {
        bn: IndicOutputRule {
            punctuation: IndicPunctuation::Native,
            numerals: IndicNumerals::Native,
            ..Default::default()
        },
        ..Default::default()
    }
}

fn bengali_romanized_settings() -> IndicOutputSettings {
    IndicOutputSettings {
        bn: IndicOutputRule {
            script: IndicScript::Romanized,
            ..Default::default()
        },
        ..Default::default()
    }
}

#[test]
fn standalone_voice_command_returns_command_without_text() {
    let outcome = run_deterministic(&DeterministicInput {
        raw_text: "New line.".to_string(),
        voice_commands: true,
        ..input("")
    });

    assert_eq!(outcome.voice_command, Some(VoiceCommand::NewLine));
    assert_eq!(outcome.final_text, "");
    assert!(!outcome.matched_snippet);
    assert!(outcome.should_skip_polish);
    assert!(outcome.operations.is_empty());
}

#[test]
fn literal_voice_command_continues_as_text() {
    let outcome = run_deterministic(&DeterministicInput {
        raw_text: "Literal send.".to_string(),
        voice_commands: true,
        ..input("")
    });

    assert_eq!(outcome.voice_command, None);
    assert_eq!(outcome.final_text, "Send");
    assert!(outcome.operations.is_empty());
}

#[test]
fn literal_snippet_short_circuits_format_and_indic() {
    let body = "  Me@Example.com  ";
    let outcome = run_deterministic(&DeterministicInput {
        raw_text: "my email".to_string(),
        transcript_language: Some("bn".to_string()),
        snippets: vec![Snippet {
            trigger: "my email".to_string(),
            body: body.to_string(),
            language: None,
            enabled: true,
            preserve_literal: true,
        }],
        indic_settings: bengali_native_settings(),
        format_text: true,
        polish_enabled: true,
        preset: EnhancementPreset::CleanDictation,
        ..input("")
    });

    assert_eq!(outcome.final_text, body);
    assert!(outcome.matched_snippet);
    assert!(outcome.should_skip_polish);
    assert_eq!(outcome.operations.len(), 1);
    assert_eq!(outcome.operations[0].kind, WritingOperationKind::Snippet);
}

#[test]
fn spoken_punctuation_replacement_and_format_run_in_canonical_order() {
    let outcome = run_deterministic(&DeterministicInput {
        raw_text: "hello comma teh world".to_string(),
        spoken_punctuation: true,
        format_text: true,
        remove_fillers: true,
        remove_stutters: true,
        auto_paragraphs: false,
        replacements: vec![TextReplacementRule {
            from: "teh".to_string(),
            to: "the".to_string(),
            language: None,
            enabled: true,
        }],
        ..input("")
    });

    assert_eq!(outcome.final_text, "Hello, the world");
    assert_eq!(
        outcome
            .operations
            .iter()
            .map(|operation| operation.kind)
            .collect::<Vec<_>>(),
        vec![
            WritingOperationKind::VoiceCommand,
            WritingOperationKind::Replacement,
            WritingOperationKind::FormatTranscript,
        ]
    );
    assert_eq!(outcome.operations[0].detail, "Applied spoken punctuation");
    assert_eq!(outcome.operations[1].detail, "teh → the");
}

#[test]
fn terminal_agent_destination_detection() {
    let explicit = run_deterministic(&DeterministicInput {
        context_hint: Some(ContextHint {
            app_name: Some("Ghostty".to_string()),
            polish_destination: Some(PolishDestination::AgentPrompt),
            ..Default::default()
        }),
        ..input("Ship it.")
    });
    assert_eq!(explicit.app_category, AppCategory::Terminal);
    assert_eq!(
        explicit.polish_destination,
        Some(PolishDestination::AgentPrompt)
    );

    let from_title = run_deterministic(&DeterministicInput {
        context_hint: Some(ContextHint {
            app_name: Some("Ghostty".to_string()),
            window_title: Some("✳ Fix login".to_string()),
            ..Default::default()
        }),
        ..input("Ship it.")
    });
    assert_eq!(from_title.app_category, AppCategory::Terminal);
    assert_eq!(
        from_title.polish_destination,
        Some(PolishDestination::AgentPrompt)
    );

    let shell = run_deterministic(&DeterministicInput {
        context_hint: Some(ContextHint {
            app_name: Some("Ghostty".to_string()),
            window_title: Some("zsh".to_string()),
            ..Default::default()
        }),
        ..input("Ship it.")
    });
    assert_eq!(shell.polish_destination, Some(PolishDestination::Shell));

    let non_terminal = run_deterministic(&DeterministicInput {
        context_hint: Some(ContextHint {
            app_name: Some("Claude".to_string()),
            polish_destination: Some(PolishDestination::AgentPrompt),
            ..Default::default()
        }),
        ..input("Ship it.")
    });
    assert_eq!(non_terminal.app_category, AppCategory::AiApps);
    assert_eq!(non_terminal.polish_destination, None);
}

#[test]
fn indic_output_preferences_apply_to_final_text() {
    let outcome = run_deterministic(&DeterministicInput {
        raw_text: "মোট 7.".to_string(),
        transcript_language: Some("bn".to_string()),
        indic_settings: bengali_native_settings(),
        format_text: true,
        ..input("")
    });

    assert_eq!(outcome.final_text, "মোট ৭।");
    assert!(outcome
        .operations
        .iter()
        .any(|operation| operation.kind == WritingOperationKind::IndicOutput));
    assert!(outcome.warnings.is_empty());
}

#[test]
fn indic_warning_is_surfaced_on_outcome() {
    let outcome = run_deterministic(&DeterministicInput {
        raw_text: "মোট ৭।".to_string(),
        transcript_language: Some("bn".to_string()),
        indic_settings: bengali_romanized_settings(),
        format_text: false,
        ..input("")
    });

    assert_eq!(outcome.final_text, "মোট ৭।");
    assert!(outcome
        .warnings
        .iter()
        .any(|warning| warning.code == "indic_script_unavailable"));
}

#[test]
fn sentinel_languages_are_treated_as_absent() {
    for language in [
        "",
        "   ",
        "auto",
        "AUTO",
        " same_as_transcript ",
        "SAME_AS_TRANSCRIPT",
    ] {
        let outcome = run_deterministic(&DeterministicInput {
            raw_text: "Um, this that plan".to_string(),
            transcript_language: Some(language.to_string()),
            format_text: true,
            remove_fillers: true,
            auto_paragraphs: false,
            ..input("")
        });
        assert_eq!(
            outcome.final_text, "This that plan",
            "language: {language:?}"
        );
    }
}

#[test]
fn skip_polish_decision_and_blocker() {
    let clean = run_deterministic(&DeterministicInput {
        raw_text: "Ready.".to_string(),
        preset: EnhancementPreset::CleanDictation,
        polish_enabled: true,
        format_text: false,
        ..input("")
    });
    assert_eq!(clean.final_text, "Ready.");
    assert!(clean.should_skip_polish);
    assert_eq!(clean.skip_blocker, None);

    let filler = run_deterministic(&DeterministicInput {
        raw_text: "Um, hello.".to_string(),
        preset: EnhancementPreset::CleanDictation,
        polish_enabled: true,
        format_text: false,
        remove_fillers: true,
        ..input("")
    });
    assert!(!filler.should_skip_polish);
    assert_eq!(filler.skip_blocker, Some(SkipBlocker::FillerOrHedgeWord));

    // Desktop decides skip on pre-format text even when the delivered text is formatted.
    let pre_format = run_deterministic(&DeterministicInput {
        raw_text: "Um, hello.".to_string(),
        preset: EnhancementPreset::CleanDictation,
        polish_enabled: true,
        format_text: true,
        remove_fillers: true,
        ..input("")
    });
    assert_eq!(pre_format.final_text, "Hello.");
    assert!(!pre_format.should_skip_polish);
    assert_eq!(
        pre_format.skip_blocker,
        Some(SkipBlocker::FillerOrHedgeWord)
    );

    let spoken_punctuation = run_deterministic(&DeterministicInput {
        raw_text: "Ready.".to_string(),
        preset: EnhancementPreset::CleanDictation,
        polish_enabled: true,
        format_text: false,
        spoken_punctuation: true,
        ..input("")
    });
    assert!(!spoken_punctuation.should_skip_polish);

    let reshaping = run_deterministic(&DeterministicInput {
        raw_text: "Ready.".to_string(),
        preset: EnhancementPreset::Writing,
        polish_enabled: true,
        format_text: false,
        ..input("")
    });
    assert!(!reshaping.should_skip_polish);
    assert_eq!(reshaping.skip_blocker, Some(SkipBlocker::UnsupportedPreset));

    let disabled = run_deterministic(&DeterministicInput {
        raw_text: "Ready.".to_string(),
        preset: EnhancementPreset::CleanDictation,
        polish_enabled: false,
        format_text: false,
        ..input("")
    });
    assert!(disabled.should_skip_polish);
    assert_eq!(disabled.skip_blocker, None);
}

#[test]
fn remove_fillers_and_remove_stutters_are_independent() {
    let fillers_only = run_deterministic(&DeterministicInput {
        raw_text: "the the plan um".to_string(),
        format_text: true,
        remove_fillers: true,
        remove_stutters: false,
        auto_paragraphs: false,
        ..input("")
    });
    assert_eq!(fillers_only.final_text, "The the plan");

    let stutters_only = run_deterministic(&DeterministicInput {
        raw_text: "the the plan um".to_string(),
        format_text: true,
        remove_fillers: false,
        remove_stutters: true,
        auto_paragraphs: false,
        ..input("")
    });
    assert_eq!(stutters_only.final_text, "The plan um");
}

#[test]
fn input_and_outcome_round_trip_json() {
    let parsed: DeterministicInput = serde_json::from_str("{}").unwrap();
    assert_eq!(parsed, DeterministicInput::default());
    assert!(parsed.format_text);
    assert!(parsed.remove_fillers);
    assert!(parsed.remove_stutters);
    assert!(parsed.auto_paragraphs);

    let outcome = run_deterministic(&DeterministicInput {
        raw_text: "Hello comma world.".to_string(),
        spoken_punctuation: true,
        format_text: true,
        auto_paragraphs: false,
        preset: EnhancementPreset::CleanDictation,
        polish_enabled: true,
        ..input("")
    });
    let json = serde_json::to_string(&outcome).unwrap();
    let restored: DeterministicOutcome = serde_json::from_str(&json).unwrap();
    assert_eq!(restored, outcome);
}
