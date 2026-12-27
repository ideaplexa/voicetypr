use super::test_support::*;
use super::*;
use crate::transcription::TranscriptionWord;
use voicetypr_core::format::PauseHint;

// --- transcription adapter ---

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
fn beta5_pipeline_formatter_preserves_real_words() {
    let stage = FormatStageSettings {
        paragraphs: false,
        remove_fillers: true,
    };
    for (input, expected) in [
        ("They took him to the ER.", "They took him to the ER."),
        ("What it is is a problem.", "What it is is a problem."),
        ("Use grep -i and /i.", "Use grep -i and /i."),
        ("um, i saw the the ER.", "I saw the ER."),
    ] {
        let result = transcription(input);
        let output = format_for_transcription(input, &result, Some("en"), stage, &[])
            .unwrap_or_else(|| input.to_string());
        assert_eq!(output, expected, "sample: {input}");
    }
}
