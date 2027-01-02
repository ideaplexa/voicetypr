#[cfg(test)]
mod cli {
    use super::super::pipeline::{
        parakeet_custom_vocabulary_for_upload, raw_cli_upload_transcription,
        upload_spoken_languages,
    };
    use super::super::types::CliTranscriptionOptions;
    use crate::transcription::TranscriptionWord;

    fn word(text: &str, speaker: Option<&str>) -> TranscriptionWord {
        TranscriptionWord {
            text: text.to_string(),
            start_ms: None,
            end_ms: None,
            speaker_id: speaker.map(str::to_string),
            confidence: None,
        }
    }

    fn transcription(raw_text: &str) -> crate::transcription::TranscriptionResult {
        let job = crate::transcription::TranscriptionJob {
            source: crate::transcription::TranscriptionSource::AudioFile,
            engine: "whisper".to_string(),
            model: "base".to_string(),
            spoken_language: Some("en".to_string()),
            task: crate::transcription::TranscriptionTask::Transcribe,
        };
        crate::transcription::TranscriptionResult::new(&job, raw_text.to_string())
            .with_transcript_language(Some("en".to_string()))
    }

    #[test]
    fn explicit_language_override_does_not_merge_stored_spoken_languages() {
        let stored = Some(vec!["en".to_string(), "bn".to_string()]);
        assert_eq!(upload_spoken_languages(true, "fr", stored.clone()), ["fr"]);
        assert!(upload_spoken_languages(true, "auto", stored.clone()).is_empty());
        assert_eq!(
            upload_spoken_languages(false, "fr", stored),
            ["fr", "en", "bn"]
        );
    }

    #[test]
    fn raw_upload_transcription_preserves_recognizer_text_and_words() {
        let raw = "um hello world .";
        let mut result = transcription(raw);
        result.words = Some(vec![word("um", None), word("hello", None)]);
        let output = raw_cli_upload_transcription(&result, true);

        assert!(!CliTranscriptionOptions::default().apply_writing);
        assert_eq!(output.text, raw);
        assert_eq!(output.words.as_ref().map(Vec::len), Some(2));
        let metadata = output
            .metadata
            .expect("raw CLI metadata keeps engine timings");
        assert_eq!(metadata["engine"], serde_json::json!("whisper"));
        assert!(metadata.get("mode").is_none());
        assert!(metadata.get("ai_applied").is_none());
    }

    #[test]
    fn parakeet_vocabulary_override_uses_settings_and_desktop_fallback_is_unset() {
        let settings = crate::writing::WritingSettings {
            custom_words: vec![crate::writing::CustomWord {
                scope: Default::default(),
                source: Default::default(),
                phrase: "Voicetypr".to_string(),
                spoken_form: None,
                language: None,
                enabled: true,
            }],
            enabled_dictionary_packs: vec!["software-dev".to_string()],
            ..crate::writing::WritingSettings::default()
        };
        let options = CliTranscriptionOptions {
            writing_settings: Some(settings),
            engine_vocabulary: true,
            ..CliTranscriptionOptions::default()
        };
        let terms = parakeet_custom_vocabulary_for_upload(Some(&options), Some("en"))
            .expect("CLI override is explicit even when empty");
        assert_eq!(terms[0].text, "Voicetypr");
        assert!(terms.iter().any(|term| term.text == "Kubernetes"));

        let empty = parakeet_custom_vocabulary_for_upload(
            Some(&CliTranscriptionOptions::default()),
            Some("en"),
        )
        .expect("CLI override suppresses the desktop settings fallback");
        assert!(empty.is_empty());
        let desktop_fallback = CliTranscriptionOptions {
            engine_vocabulary: true,
            ..CliTranscriptionOptions::default()
        };
        assert!(
            parakeet_custom_vocabulary_for_upload(Some(&desktop_fallback), Some("en")).is_none()
        );
        assert!(parakeet_custom_vocabulary_for_upload(None, Some("en")).is_none());
    }
}

#[cfg(test)]
mod diarization_tests {
    use super::super::types::group_words_into_speaker_text;
    use crate::transcription::TranscriptionWord;

    fn word(text: &str, speaker: Option<&str>) -> TranscriptionWord {
        TranscriptionWord {
            text: text.to_string(),
            start_ms: None,
            end_ms: None,
            speaker_id: speaker.map(str::to_string),
            confidence: None,
        }
    }

    #[test]
    fn two_speakers_produces_two_paragraphs() {
        let words = vec![
            word("Hello", Some("Speaker 0")),
            word("world.", Some("Speaker 0")),
            word("Thanks.", Some("Speaker 1")),
        ];
        let result = group_words_into_speaker_text(&words);
        assert_eq!(result, "Speaker 0: Hello world.\n\nSpeaker 1: Thanks.");
    }

    #[test]
    fn single_speaker_produces_one_block() {
        let words = vec![
            word("Hello", Some("Speaker 0")),
            word("world.", Some("Speaker 0")),
        ];
        let result = group_words_into_speaker_text(&words);
        assert_eq!(result, "Speaker 0: Hello world.");
    }

    #[test]
    fn no_speaker_produces_single_block_without_prefix() {
        let words = vec![word("Hello", None), word("world.", None)];
        let result = group_words_into_speaker_text(&words);
        assert_eq!(result, "Hello world.");
    }

    #[test]
    fn empty_input_returns_empty_string() {
        assert_eq!(group_words_into_speaker_text(&[]), "");
    }

    #[test]
    fn words_without_speaker_continue_current_run() {
        let words = vec![
            word("Hello", Some("Speaker 0")),
            word("there", None), // no speaker → continue Speaker 0 run
            word("Goodbye.", Some("Speaker 1")),
        ];
        let result = group_words_into_speaker_text(&words);
        assert_eq!(result, "Speaker 0: Hello there\n\nSpeaker 1: Goodbye.");
    }

    #[test]
    fn three_speaker_switches() {
        let words = vec![
            word("A", Some("Speaker 0")),
            word("B", Some("Speaker 1")),
            word("C", Some("Speaker 0")),
        ];
        let result = group_words_into_speaker_text(&words);
        assert_eq!(result, "Speaker 0: A\n\nSpeaker 1: B\n\nSpeaker 0: C");
    }

    // Soniox tokens carry their own leading whitespace and punctuation.
    #[test]
    fn soniox_style_pre_spaced_tokens_no_double_space() {
        // Soniox emits tokens like "How", " are", " you", "?"
        let words = vec![
            word("How", Some("Speaker 0")),
            word(" are", Some("Speaker 0")),
            word(" you", Some("Speaker 0")),
            word("?", Some("Speaker 0")),
        ];
        let result = group_words_into_speaker_text(&words);
        assert_eq!(result, "Speaker 0: How are you?");
    }

    #[test]
    fn soniox_style_two_speakers_pre_spaced() {
        let words = vec![
            word("Hello", Some("Speaker 0")),
            word(" there", Some("Speaker 0")),
            word(".", Some("Speaker 0")),
            word("How", Some("Speaker 1")),
            word(" are", Some("Speaker 1")),
            word(" you", Some("Speaker 1")),
            word("?", Some("Speaker 1")),
        ];
        let result = group_words_into_speaker_text(&words);
        assert_eq!(result, "Speaker 0: Hello there.\n\nSpeaker 1: How are you?");
    }
}
