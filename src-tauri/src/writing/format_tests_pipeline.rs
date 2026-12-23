use super::test_support::*;
use super::*;

// --- scripts without English rules ---

#[test]
fn bangla_hindi_and_cjk_are_untouched() {
    let opts = FormatOptions {
        language: "en",
        remove_fillers: true,
        paragraphs: true,
        ..FormatOptions::default()
    };
    for sample in [
        "আমি ভালো আছি। তুমি কেমন আছো?",
        "मैं ठीक हूँ। आप कैसे हैं?",
        "今日は天気がいいです。散歩に行きましょう。",
        "你好，我今天很好。",
    ] {
        assert_eq!(fmt(sample, &opts), sample, "sample: {sample}");
    }
}

#[test]
fn non_latin_text_with_stray_spaces_is_only_space_normalized() {
    assert_eq!(fmt("আমি  ভালো .", &en()), "আমি ভালো.");
}

// --- pipeline glue ---

#[test]
fn stage_runs_only_for_deterministic_non_literal_output() {
    assert!(should_run_format_stage(false, false));
    assert!(!should_run_format_stage(false, true));
    assert!(!should_run_format_stage(true, false));
    assert!(!should_run_format_stage(true, true));
}

#[test]
fn glue_formats_with_engine_casing_and_language() {
    let stage = FormatStageSettings {
        paragraphs: true,
        remove_fillers: false,
        ..FormatStageSettings::default()
    };
    let whisper = transcription("hello world. i agree");
    assert_eq!(
        format_for_transcription("hello world. i agree", &whisper, Some("en"), stage, &[]),
        Some("Hello world. I agree".to_string())
    );
    let mut parakeet = transcription("hello world. i agree");
    parakeet.engine = "parakeet".to_string();
    assert_eq!(
        format_for_transcription("hello world. i agree", &parakeet, Some("en"), stage, &[]),
        None
    );
}

#[test]
fn unknown_language_infers_english_only_when_function_words_lead_uniquely() {
    let stage = FormatStageSettings {
        paragraphs: false,
        remove_fillers: true,
        ..FormatStageSettings::default()
    };
    let english = transcription("Um, I'm not sure, but let's see.");
    assert_eq!(
        format_for_transcription(
            "Um, I'm not sure, but let's see.",
            &english,
            None,
            stage,
            &[]
        ),
        Some("I'm not sure, but let's see.".to_string())
    );
    assert_eq!(
        format_for_transcription(
            "Um, I'm not sure, but let's see.",
            &english,
            Some(""),
            stage,
            &[]
        ),
        Some("I'm not sure, but let's see.".to_string())
    );
    let german = transcription("Das ist um 5 Uhr");
    assert_eq!(
        format_for_transcription("Das ist um 5 Uhr", &german, None, stage, &[]),
        None
    );
    let ambiguous_german = transcription("Er war in Berlin um acht.");
    assert_eq!(
        format_for_transcription(
            "Er war in Berlin um acht.",
            &ambiguous_german,
            None,
            stage,
            &[]
        ),
        None,
        "cross-language words must not license English filler removal"
    );
}

#[test]
fn glue_inserts_paragraphs_from_segment_gaps() {
    let first = words(45, ".");
    let second = words(20, ".");
    let text = format!("{first} {second}");
    let result = transcription(&text).with_segments(vec![
        segment(&format!(" {first}"), 0, 20_000),
        segment(&format!(" {second}"), 23_000, 30_000),
    ]);
    let stage = FormatStageSettings {
        paragraphs: true,
        remove_fillers: false,
        ..FormatStageSettings::default()
    };
    let out = format_for_transcription(&text, &result, Some("en"), stage, &[]).unwrap();
    assert!(out.contains(".\n\n"));
    let off = FormatStageSettings {
        paragraphs: false,
        remove_fillers: false,
        ..FormatStageSettings::default()
    };
    let out = format_for_transcription(&text, &result, Some("en"), off, &[]).unwrap();
    assert!(!out.contains('\n'));
}

#[test]
fn protected_terms_come_from_enabled_library_entries() {
    use crate::writing::{CustomWord, TextReplacementRule};
    let settings = WritingSettings {
        replacements: vec![
            TextReplacementRule {
                from: "a".into(),
                to: "kubectl".into(),
                language: None,
                enabled: true,
            },
            TextReplacementRule {
                from: "b".into(),
                to: "off".into(),
                language: None,
                enabled: false,
            },
        ],
        custom_words: vec![CustomWord {
            scope: Default::default(),
            source: Default::default(),
            phrase: "pnpm".into(),
            spoken_form: None,
            language: None,
            enabled: true,
        }],
        ..WritingSettings::default()
    };
    assert_eq!(protected_terms(&settings, None), vec!["pnpm", "kubectl"]);
}

#[test]
fn protected_terms_include_enabled_packs_after_personal_entries() {
    use crate::writing::CustomWord;
    let settings = WritingSettings {
        custom_words: vec![CustomWord {
            scope: Default::default(),
            source: Default::default(),
            phrase: "PersonalTerm".into(),
            spoken_form: None,
            language: None,
            enabled: true,
        }],
        enabled_dictionary_packs: vec!["legal-de".into(), "legal-en".into(), "software-dev".into()],
        ..WritingSettings::default()
    };

    let terms = protected_terms(&settings, Some("en"));
    assert_eq!(terms[0], "PersonalTerm");
    assert!(terms.contains(&"Kubernetes".to_string()));
    assert!(terms.contains(&"kubectl".to_string()));
    assert!(!terms.contains(&"indemnification".to_string()));
    assert!(!terms.contains(&"service mesh".to_string()));
    assert!(!terms.contains(&"ABGB".to_string()));

    let german = protected_terms(&settings, Some("de-AT"));
    assert!(german.contains(&"ABGB".to_string()));
    assert!(german.contains(&"Kubernetes".to_string()));
}

// --- idempotence and edge cases ---

#[test]
fn formatting_twice_equals_formatting_once() {
    let samples = [
        "um, i think th- the plan works. so, uh, we we go. is it? yes.",
        "hello  world .\n\nsecond  line ,  ok. then i go",
        "see https://example.com/a. then user@example.com. ok",
        "Th- the the end. Um. It works.",
        "he said \"go.\" then left... maybe? ok",
        "let x = 1\nafter that. i guess",
    ];
    let opts = FormatOptions {
        language: "en",
        remove_fillers: true,
        paragraphs: true,
        ..FormatOptions::default()
    };
    for sample in samples {
        let once = format_transcript(sample, &[], &opts).into_owned();
        let twice = format_transcript(&once, &[], &opts).into_owned();
        assert_eq!(once, twice, "sample: {sample}");
    }
}

#[test]
fn paragraph_output_is_idempotent() {
    let text = format!("{} {}", words(45, "."), words(20, "."));
    let hints = [PauseHint {
        words_before: 45,
        gap_ms: 2_000,
    }];
    let once = format_transcript(&text, &hints, &para_opts()).into_owned();
    let twice = format_transcript(&once, &hints, &para_opts()).into_owned();
    assert_eq!(once, twice);
}

#[test]
fn empty_and_blank_text_is_borrowed() {
    assert!(matches!(
        format_transcript("", &[], &en()),
        Cow::Borrowed("")
    ));
    assert!(matches!(
        format_transcript("   ", &[], &en()),
        Cow::Borrowed(_)
    ));
}

#[test]
fn trailing_space_is_kept() {
    assert_eq!(fmt("hello there. ", &en()), "Hello there. ");
}

#[test]
fn lone_punctuation_tokens_survive() {
    assert_eq!(fmt("one - two. three", &en()), "One - two. Three");
}

fn editing(editing_commands: bool, spoken_punctuation: bool) -> WritingSettings {
    WritingSettings {
        editing_commands,
        spoken_punctuation,
        ..WritingSettings::default()
    }
}

#[test]
fn inline_edits_are_gated_by_editing_commands() {
    let sample = "send the draft to Alex scratch that send it to Sam";
    assert_eq!(apply_editing_commands(sample, &editing(false, false)), None);

    let on = editing(true, false);
    for (said, written) in [
        (sample, "send it to Sam"),
        (
            "we should ship Tuesday. Wait, scratch that, ship Thursday",
            "we should ship Tuesday. ship Thursday",
        ),
        ("first point is speed. delete last sentence", ""),
        ("hello world delete last word", "hello"),
        ("line one new line line two", "line one\nline two"),
        ("para one new paragraph para two", "para one\n\npara two"),
        (
            "line one literal new line line two",
            "line one new line line two",
        ),
    ] {
        assert_eq!(apply_editing_commands(said, &on).as_deref(), Some(written));
    }
    assert_eq!(apply_editing_commands("scratch that", &on), None);
}

#[test]
fn inline_edits_compose_safely_with_spoken_punctuation() {
    use crate::writing::{classify_utterance, run_deterministic_stages, Utterance, VoiceCommand};

    let both = editing(true, true);
    let run = |said| run_deterministic_stages(said, false, Some("en"), &both, &mut Vec::new()).text;
    // Spoken punctuation owns the breaks and the escape; "scratch that" still runs.
    assert_eq!(
        run("line one literal new line line two"),
        "line one new line line two"
    );
    assert_eq!(
        run("line one new line line two scratch that line three"),
        "line one\nline three"
    );

    // Standalone whole-utterance commands are still owned by voice_commands.
    assert_eq!(
        classify_utterance("scratch that", Some("en"), true),
        Utterance::Command(VoiceCommand::DeleteThat)
    );
    assert_eq!(
        classify_utterance("literal scratch that", Some("en"), false),
        Utterance::Literal("scratch that".to_string())
    );
}
