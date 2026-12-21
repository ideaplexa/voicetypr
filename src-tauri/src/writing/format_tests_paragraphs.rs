use super::test_support::*;
use super::*;

// --- paragraphs ---

#[test]
fn long_take_breaks_at_a_long_pause_after_a_sentence_end() {
    let text = format!("{} {}", words(45, "."), words(20, "."));
    let hints = [PauseHint {
        words_before: 45,
        gap_ms: 2_000,
    }];
    let out = format_transcript(&text, &hints, &para_opts()).into_owned();
    assert_eq!(out, format!("{}\n\n{}", words(45, "."), words(20, ".")));
}

#[test]
fn pause_in_the_middle_of_a_sentence_does_not_break() {
    let text = format!("{} {}", words(45, ""), words(20, "."));
    let hints = [PauseHint {
        words_before: 45,
        gap_ms: 2_000,
    }];
    let out = format_transcript(&text, &hints, &para_opts()).into_owned();
    assert!(!out.contains('\n'));
}

#[test]
fn short_pause_does_not_break() {
    let text = format!("{} {}", words(45, "."), words(20, "."));
    let hints = [PauseHint {
        words_before: 45,
        gap_ms: 1_499,
    }];
    assert!(!format_transcript(&text, &hints, &para_opts()).contains('\n'));
}

#[test]
fn short_take_never_breaks() {
    let text = format!("{} {}", words(10, "."), words(10, "."));
    let hints = [PauseHint {
        words_before: 10,
        gap_ms: 5_000,
    }];
    assert!(!format_transcript(&text, &hints, &para_opts()).contains('\n'));
}

#[test]
fn thirty_seconds_of_audio_makes_a_take_long() {
    let text = format!("{} {}", words(40, "."), words(10, "."));
    let hints = [PauseHint {
        words_before: 40,
        gap_ms: 2_000,
    }];
    let mut opts = para_opts();
    assert!(!format_transcript(&text, &hints, &opts).contains('\n'));
    opts.audio_duration_ms = Some(30_000);
    assert!(format_transcript(&text, &hints, &opts).contains("\n\n"));
}

#[test]
fn paragraphs_off_never_breaks() {
    let text = format!("{} {}", words(45, "."), words(20, "."));
    let hints = [PauseHint {
        words_before: 45,
        gap_ms: 2_000,
    }];
    let mut opts = para_opts();
    opts.paragraphs = false;
    assert!(!format_transcript(&text, &hints, &opts).contains('\n'));
}

#[test]
fn no_break_without_pause_hints() {
    let text = format!("{} {}", words(45, "."), words(20, "."));
    assert!(!format_transcript(&text, &[], &para_opts()).contains('\n'));
}

#[test]
fn at_most_one_break_per_forty_words() {
    let text = format!("{} {} {}", words(45, "."), words(20, "."), words(30, "."));
    let hints = [
        PauseHint {
            words_before: 45,
            gap_ms: 2_000,
        },
        PauseHint {
            words_before: 65,
            gap_ms: 3_000,
        },
    ];
    let out = format_transcript(&text, &hints, &para_opts()).into_owned();
    assert_eq!(out.matches("\n\n").count(), 1);
    assert!(out.contains(&format!("{}\n\n", words(45, "."))));
}

#[test]
fn later_break_is_allowed_after_forty_more_words() {
    let text = format!("{} {} {}", words(45, "."), words(45, "."), words(20, "."));
    let hints = [
        PauseHint {
            words_before: 45,
            gap_ms: 2_000,
        },
        PauseHint {
            words_before: 90,
            gap_ms: 2_000,
        },
    ];
    let out = format_transcript(&text, &hints, &para_opts()).into_owned();
    assert_eq!(out.matches("\n\n").count(), 2);
}

#[test]
fn no_break_before_a_very_short_last_sentence() {
    let text = format!("{} {}", words(65, "."), words(4, "."));
    let hints = [PauseHint {
        words_before: 65,
        gap_ms: 3_000,
    }];
    assert!(!format_transcript(&text, &hints, &para_opts()).contains('\n'));
}

#[test]
fn no_break_inside_a_url() {
    let mut text = words(44, "");
    text.push_str(" https://example.com/page.");
    text.push(' ');
    text.push_str(&words(20, "."));
    let hints = [PauseHint {
        words_before: 45,
        gap_ms: 3_000,
    }];
    let out = format_transcript(&text, &hints, &para_opts()).into_owned();
    assert!(!out.contains('\n'));
}

#[test]
fn engine_paragraphs_are_left_untouched() {
    let text = format!("{}\n\n{}", words(45, "."), words(45, "."));
    let hints = [PauseHint {
        words_before: 45,
        gap_ms: 3_000,
    }];
    let out = format_transcript(&text, &hints, &para_opts()).into_owned();
    assert_eq!(out, text);
}

#[test]
fn break_survives_filler_removal_before_it() {
    let mut first = words(44, "");
    first.push_str(" um uh.");
    let text = format!("{} {}", first, words(20, "."));
    // The pause comes after the 45 words including the two fillers.
    let hints = [PauseHint {
        words_before: 46,
        gap_ms: 2_500,
    }];
    let mut opts = para_opts();
    opts.remove_fillers = true;
    let out = format_transcript(&text, &hints, &opts).into_owned();
    assert!(out.contains(".\n\n"), "{out}");
    assert!(!out.contains("um"));
}

#[test]
fn capital_follows_a_paragraph_break() {
    let text = format!("{} {}", words(45, "."), words(20, "."));
    let hints = [PauseHint {
        words_before: 45,
        gap_ms: 2_000,
    }];
    let opts = FormatOptions {
        language: "en",
        paragraphs: true,
        ..FormatOptions::default()
    };
    let out = format_transcript(&text, &hints, &opts).into_owned();
    assert!(out.contains("\n\nWorda"), "{out}");
}

// --- pause hints ---

#[test]
fn hints_come_from_gaps_between_spans() {
    let spans = [
        TimedSpan {
            text: " one two.",
            start_ms: Some(0),
            end_ms: Some(1_000),
        },
        TimedSpan {
            text: " three.",
            start_ms: Some(3_200),
            end_ms: Some(4_000),
        },
        TimedSpan {
            text: " four five.",
            start_ms: Some(4_100),
            end_ms: Some(5_000),
        },
    ];
    let hints = pause_hints_from_spans(&spans, 5);
    assert_eq!(
        hints,
        vec![
            PauseHint {
                words_before: 2,
                gap_ms: 2_200
            },
            PauseHint {
                words_before: 3,
                gap_ms: 100
            },
        ]
    );
}

#[test]
fn hints_require_matching_word_counts() {
    let spans = [
        TimedSpan {
            text: "one two.",
            start_ms: Some(0),
            end_ms: Some(1_000),
        },
        TimedSpan {
            text: "three.",
            start_ms: Some(3_000),
            end_ms: Some(4_000),
        },
    ];
    assert!(pause_hints_from_spans(&spans, 4).is_empty());
    assert_eq!(pause_hints_from_spans(&spans, 3).len(), 1);
}

#[test]
fn hints_skip_untimed_gaps_and_ignore_punctuation_only_tokens() {
    let spans = [
        TimedSpan {
            text: "one ,",
            start_ms: None,
            end_ms: None,
        },
        TimedSpan {
            text: "two",
            start_ms: Some(2_000),
            end_ms: Some(3_000),
        },
        TimedSpan {
            text: "three",
            start_ms: Some(6_000),
            end_ms: Some(7_000),
        },
    ];
    let hints = pause_hints_from_spans(&spans, 3);
    assert_eq!(
        hints,
        vec![PauseHint {
            words_before: 2,
            gap_ms: 3_000
        }]
    );
}

#[test]
fn transcription_hints_use_segments() {
    let result = transcription("one two. three four.").with_segments(vec![
        segment(" one two.", 0, 1_000),
        segment(" three four.", 4_000, 5_000),
    ]);
    let hints = pause_hints_for_transcription("one two. three four.", &result);
    assert_eq!(
        hints,
        vec![PauseHint {
            words_before: 2,
            gap_ms: 3_000
        }]
    );
    assert_eq!(audio_duration_ms(&result), Some(5_000));
}

#[test]
fn transcription_hints_are_empty_when_text_was_rewritten() {
    let result = transcription("one two. three four.").with_segments(vec![
        segment(" one two.", 0, 1_000),
        segment(" three four.", 4_000, 5_000),
    ]);
    assert!(pause_hints_for_transcription("one two. three.", &result).is_empty());
    assert!(pause_hints_for_transcription("one two.\nthree four.", &result).is_empty());
}

#[test]
fn transcription_hints_prefer_timed_words() {
    let mut result = transcription("a b c");
    result.words = Some(
        ["a", "b", "c"]
            .iter()
            .enumerate()
            .map(|(i, text)| TranscriptionWord {
                text: (*text).to_string(),
                start_ms: Some(i as u64 * 3_000),
                end_ms: Some(i as u64 * 3_000 + 500),
                speaker_id: None,
                confidence: None,
            })
            .collect(),
    );
    let hints = pause_hints_for_transcription("a b c", &result);
    assert_eq!(hints.len(), 2);
    assert_eq!(
        hints[0],
        PauseHint {
            words_before: 1,
            gap_ms: 2_500
        }
    );
}

#[test]
fn native_casing_engines_are_named() {
    assert!(engine_has_native_casing("parakeet"));
    assert!(engine_has_native_casing("Soniox"));
    assert!(engine_has_native_casing("deepgram"));
    assert!(engine_has_native_casing("assemblyai"));
    assert!(!engine_has_native_casing("whisper"));
    assert!(!engine_has_native_casing("groq"));
}
