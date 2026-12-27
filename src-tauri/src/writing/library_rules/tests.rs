    use super::*;
    use crate::writing::{Snippet, WritingOperationKind};

    #[test]
    fn test_snippet_stt_punctuation_preserves_eligibility_and_literal_body() {
        let settings = WritingSettings {
            snippets: vec![
                Snippet {
                    trigger: "insert qa signature".to_string(),
                    body: "disabled body".to_string(),
                    language: Some("en".to_string()),
                    enabled: false,
                    preserve_literal: true,
                },
                Snippet {
                    trigger: "insert qa signature".to_string(),
                    body: "wrong language".to_string(),
                    language: Some("fr".to_string()),
                    enabled: true,
                    preserve_literal: true,
                },
                Snippet {
                    trigger: "insert qa signature".to_string(),
                    body: "regards from the qa fixture.".to_string(),
                    language: Some("en".to_string()),
                    enabled: true,
                    preserve_literal: true,
                },
            ],
            ..WritingSettings::default()
        };
        let mut operations = Vec::new();

        let result = apply_library_rules(
            "Insert QA Signature.",
            &settings,
            Some("en"),
            &mut operations,
        );

        assert_eq!(result.text, "regards from the qa fixture.");
        assert!(result.literal_locked);
        assert_eq!(operations.len(), 1);
        assert_eq!(operations[0].kind, WritingOperationKind::Snippet);
    }

    #[test]
    fn test_sanitize_transcript_is_mechanical_only() {
        let cleaned = sanitize_transcript(" \r\nhello\rworld\tthere\0\u{0008} ", false);
        assert_eq!(cleaned.as_ref(), "hello\nworld\tthere");

        let semantic_text = "um I mean send it to Bob no Alice period";
        let untouched = sanitize_transcript(semantic_text, false);
        assert!(matches!(untouched, Cow::Borrowed(_)));
        assert_eq!(untouched.as_ref(), semantic_text);
    }

    #[test]
    fn beta5_sanitize_preserves_hint_like_prose_and_attached_prefixes() {
        for sample in [
            "Hello, this is a well-punctuated transcript.txt file.",
            "Hello, this is a well-punctuated transcript... or so I thought.",
            "She said Hello, this is a well-punctuated transcript. Then she left.",
            "Please write this in a formal tone for the client.",
            "The phrase well-punctuated transcript belongs in the notes.",
            "Keep this sentence. Hello, this is a well-punctuated transcript.",
        ] {
            assert_eq!(
                sanitize_transcript(sample, true).as_ref(),
                sample,
                "sample: {sample}"
            );
        }
    }

    #[test]
    fn test_sanitize_transcript_strips_an_echoed_style_hint() {
        use super::super::vocabulary::WHISPER_STYLE_HINT;
        assert_eq!(sanitize_transcript(WHISPER_STYLE_HINT, true).as_ref(), "");
        assert_eq!(
            sanitize_transcript(&format!("{WHISPER_STYLE_HINT} Send it now."), true).as_ref(),
            "Send it now."
        );
        assert!(matches!(
            sanitize_transcript("Hello, this is a normal take.", true),
            Cow::Borrowed(_)
        ));
    }

    #[test]
    fn test_library_rules_run_after_mechanical_cleanup() {
        let settings = WritingSettings {
            snippets: vec![Snippet {
                trigger: "insert note".to_string(),
                body: "Saved body".to_string(),
                language: Some("en".to_string()),
                enabled: true,
                preserve_literal: true,
            }],
            ..WritingSettings::default()
        };
        let cleaned = sanitize_transcript("\r\ninsert note\n", false);
        let mut ops = Vec::new();
        let result = apply_library_rules(cleaned.as_ref(), &settings, Some("en"), &mut ops);

        assert_eq!(result.text, "Saved body");
        assert!(result.literal_locked);
        assert_eq!(ops.len(), 1);
        assert_eq!(ops[0].kind, WritingOperationKind::Snippet);
    }
