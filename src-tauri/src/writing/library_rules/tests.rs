    use super::*;
    use crate::writing::Snippet;

    #[test]
    fn regional_transcripts_use_base_language_dictionary_entries() {
        let replacements = [TextReplacementRule {
            from: "voice typer".into(),
            to: "Voicetypr".into(),
            language: Some("de".into()),
            enabled: true,
        }];
        let words = [CustomWord {
            scope: Default::default(),
            source: Default::default(),
            phrase: "OpenAI".into(),
            spoken_form: Some("open ai".into()),
            language: Some("de".into()),
            enabled: true,
        }];
        let snippets = [Snippet {
            trigger: "insert note".into(),
            body: "Saved body".into(),
            language: Some("de".into()),
            enabled: true,
            preserve_literal: true,
        }];
        for language in ["de-AT", "de-CH", "de_DE"] {
            let (text, operations) = apply_text_replacements(
                "voice typer open ai",
                &replacements,
                &words,
                Some(language),
            );
            assert_eq!(text, "Voicetypr OpenAI");
            assert_eq!(operations.len(), 2);
            assert!(match_snippet("insert note", &snippets, Some(language)).is_some());
        }
        assert!(match_snippet("insert note", &snippets, Some("en-GB")).is_none());
    }

    #[test]
    fn test_apply_text_replacements_prefers_explicit_rules() {
        let replacements = vec![TextReplacementRule {
            from: "voice typer".to_string(),
            to: "Voicetypr".to_string(),
            language: Some("en".to_string()),
            enabled: true,
        }];
        let custom_words = vec![CustomWord {
            scope: Default::default(),
            source: Default::default(),
            phrase: "Voicetypr".to_string(),
            spoken_form: Some("voice typer".to_string()),
            language: Some("en".to_string()),
            enabled: true,
        }];

        let (text, ops) = apply_text_replacements(
            "voice typer rules",
            &replacements,
            &custom_words,
            Some("en"),
        );

        assert_eq!(text, "Voicetypr rules");
        assert_eq!(ops.len(), 1);
        assert_eq!(ops[0].kind, WritingOperationKind::Replacement);
    }

    #[test]
    fn test_custom_word_spoken_form_creates_correction() {
        let (text, ops) = apply_text_replacements(
            "voice typer launched",
            &[],
            &[CustomWord {
                scope: Default::default(),
                source: Default::default(),
                phrase: "Voicetypr".to_string(),
                spoken_form: Some("voice typer".to_string()),
                language: Some("en".to_string()),
                enabled: true,
            }],
            Some("en"),
        );

        assert_eq!(text, "Voicetypr launched");
        assert_eq!(ops.len(), 1);
    }

    #[test]
    fn test_snippet_match_is_whole_utterance_only() {
        let snippets = vec![Snippet {
            trigger: "insert note".to_string(),
            body: "Saved body".to_string(),
            language: None,
            enabled: true,
            preserve_literal: true,
        }];

        assert!(match_snippet("insert note", &snippets, Some("en")).is_some());
        assert!(match_snippet("Insert note.", &snippets, Some("en")).is_some());
        assert!(match_snippet("insert note!", &snippets, Some("en")).is_some());
        assert!(match_snippet("insert note?", &snippets, Some("en")).is_some());
        assert!(match_snippet("please insert note", &snippets, Some("en")).is_none());
        assert!(match_snippet("please insert note.", &snippets, Some("en")).is_none());
        assert!(match_snippet("insert note,", &snippets, Some("en")).is_none());
        assert!(match_snippet("insert note..", &snippets, Some("en")).is_none());
        assert!(match_snippet("insert. note", &snippets, Some("en")).is_none());
    }

    #[test]
    fn test_snippet_exact_punctuated_trigger_wins_before_stt_fallback() {
        let snippets = vec![
            Snippet {
                trigger: "insert note".to_string(),
                body: "Unpunctuated trigger".to_string(),
                language: None,
                enabled: true,
                preserve_literal: true,
            },
            Snippet {
                trigger: "insert note.".to_string(),
                body: "Explicit punctuated trigger".to_string(),
                language: None,
                enabled: true,
                preserve_literal: true,
            },
        ];

        let matched = match_snippet("INSERT NOTE.", &snippets, Some("en")).expect("snippet match");
        assert_eq!(matched.body, "Explicit punctuated trigger");

        let fallback = match_snippet("insert note!", &snippets, Some("en")).expect("fallback");
        assert_eq!(fallback.body, "Unpunctuated trigger");
        assert!(match_snippet("insert note..", &snippets, Some("en")).is_none());
    }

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
    fn test_phrase_only_custom_word_does_not_replace_text() {
        let (text, ops) = apply_text_replacements(
            "shawn joined the call",
            &[],
            &[CustomWord {
                scope: Default::default(),
                source: Default::default(),
                phrase: "Sean".to_string(),
                spoken_form: None,
                language: Some("en".to_string()),
                enabled: true,
            }],
            Some("en"),
        );

        assert_eq!(text, "shawn joined the call");
        assert!(ops.is_empty());
    }

    #[test]
    fn test_replacements_require_boundaries_and_language_match() {
        let replacements = vec![TextReplacementRule {
            from: "react".to_string(),
            to: "React".to_string(),
            language: Some("en".to_string()),
            enabled: true,
        }];

        let (identifier_text, identifier_ops) =
            apply_text_replacements("createReactiveStore", &replacements, &[], Some("en"));
        assert_eq!(identifier_text, "createReactiveStore");
        assert!(identifier_ops.is_empty());

        let (language_text, language_ops) =
            apply_text_replacements("react", &replacements, &[], Some("fr"));
        assert_eq!(language_text, "react");
        assert!(language_ops.is_empty());
    }

    #[test]
    fn test_replacements_protect_word_tokens_urls_and_emails() {
        let replacements = vec![TextReplacementRule {
            from: "foo".to_string(),
            to: "bar".to_string(),
            language: Some("en".to_string()),
            enabled: true,
        }];

        let (protected_text, protected_ops) = apply_text_replacements(
            "foo_bar https://example.com/foo user@foo.com",
            &replacements,
            &[],
            Some("en"),
        );
        assert_eq!(
            protected_text,
            "foo_bar https://example.com/foo user@foo.com"
        );
        assert!(protected_ops.is_empty());

        let (boundary_text, boundary_ops) =
            apply_text_replacements("foo foo, (foo) end foo", &replacements, &[], Some("en"));
        assert_eq!(boundary_text, "bar bar, (bar) end bar");
        assert_eq!(boundary_ops.len(), 4);
    }

    #[test]
    fn test_replacement_provenance_records_selected_rules() {
        let result = apply_text_replacements_with_provenance(
            "voice typer uses react",
            &[TextReplacementRule {
                from: "voice typer".to_string(),
                to: "Voicetypr".to_string(),
                language: Some("en".to_string()),
                enabled: true,
            }],
            &[CustomWord {
                scope: Default::default(),
                source: Default::default(),
                phrase: "React".to_string(),
                spoken_form: Some("react".to_string()),
                language: Some("en".to_string()),
                enabled: true,
            }],
            Some("en"),
        );

        assert_eq!(result.text, "Voicetypr uses React");
        assert_eq!(result.provenance.len(), 2);
        assert_eq!(result.provenance[0].source_form, "voice typer");
        assert_eq!(result.provenance[0].target_text, "Voicetypr");
        assert_eq!(
            result.provenance[0].source_kind,
            LibraryRuleSourceKind::ExplicitReplacement
        );
        assert_eq!(
            (result.provenance[0].start, result.provenance[0].end),
            (0, 11)
        );
        assert_eq!(
            (
                result.provenance[0].target_start,
                result.provenance[0].target_end
            ),
            (0, 9)
        );
        assert_eq!(result.provenance[1].source_form, "react");
        assert_eq!(result.provenance[1].target_text, "React");
        assert_eq!(
            result.provenance[1].source_kind,
            LibraryRuleSourceKind::CustomWordSpokenForm
        );
    }

    #[test]
    fn test_replacement_provenance_tracks_only_applied_rules() {
        let result = apply_text_replacements_with_provenance(
            "voice typer",
            &[TextReplacementRule {
                from: "voice typer".to_string(),
                to: "Voicetypr".to_string(),
                language: Some("en".to_string()),
                enabled: true,
            }],
            &[
                CustomWord {
                    scope: Default::default(),
                    source: Default::default(),
                    phrase: "Voicetypr".to_string(),
                    spoken_form: Some("voice typer".to_string()),
                    language: Some("en".to_string()),
                    enabled: true,
                },
                CustomWord {
                    scope: Default::default(),
                    source: Default::default(),
                    phrase: "Sean".to_string(),
                    spoken_form: None,
                    language: Some("en".to_string()),
                    enabled: true,
                },
                CustomWord {
                    scope: Default::default(),
                    source: Default::default(),
                    phrase: "Bonjour".to_string(),
                    spoken_form: Some("hello".to_string()),
                    language: Some("fr".to_string()),
                    enabled: true,
                },
            ],
            Some("en"),
        );

        assert_eq!(result.text, "Voicetypr");
        assert_eq!(result.provenance.len(), 1);
        assert_eq!(
            result.provenance[0].source_kind,
            LibraryRuleSourceKind::ExplicitReplacement
        );
    }

    #[test]
    fn test_final_guard_restores_only_provenance_sources() {
        let replacement_result = apply_text_replacements_with_provenance(
            "voice typer is fast",
            &[TextReplacementRule {
                from: "voice typer".to_string(),
                to: "Voicetypr".to_string(),
                language: Some("en".to_string()),
                enabled: true,
            }],
            &[],
            Some("en"),
        );

        let (guarded, ops) = apply_final_restoration_guard(
            "voice typer is fast",
            &replacement_result.provenance,
            false,
            false,
        );

        assert_eq!(guarded, "Voicetypr is fast");
        assert_eq!(ops.len(), 1);
        assert_eq!(ops[0].kind, WritingOperationKind::FinalGuard);

        let (unproven, unproven_ops) =
            apply_final_restoration_guard("voice typer is fast", &[], false, false);
        assert_eq!(unproven, "voice typer is fast");
        assert!(unproven_ops.is_empty());
    }

    #[test]
    fn test_final_guard_skips_literal_and_language_transform_paths() {
        let provenance = vec![LibraryRuleApplication {
            source_form: "voice typer".to_string(),
            target_text: "Voicetypr".to_string(),
            source_kind: LibraryRuleSourceKind::ExplicitReplacement,
            language_scope: Some("en".to_string()),
            start: 0,
            end: 11,
            target_start: 0,
            target_end: 9,
        }];

        let (literal_text, literal_ops) =
            apply_final_restoration_guard("voice typer", &provenance, true, false);
        assert_eq!(literal_text, "voice typer");
        assert!(literal_ops.is_empty());

        let (translated_text, translated_ops) =
            apply_final_restoration_guard("voice typer", &provenance, false, true);
        assert_eq!(translated_text, "voice typer");
        assert!(translated_ops.is_empty());
    }

    #[test]
    fn test_final_guard_respects_boundaries() {
        let provenance = vec![LibraryRuleApplication {
            source_form: "react".to_string(),
            target_text: "React".to_string(),
            source_kind: LibraryRuleSourceKind::ExplicitReplacement,
            language_scope: Some("en".to_string()),
            start: 0,
            end: 5,
            target_start: 20,
            target_end: 25,
        }];

        let (guarded, ops) =
            apply_final_restoration_guard("createReactiveStore react", &provenance, false, false);

        assert_eq!(guarded, "createReactiveStore React");
        assert_eq!(ops.len(), 1);

        let (shifted, shifted_ops) =
            apply_final_restoration_guard("please react", &provenance, false, false);
        assert_eq!(shifted, "please react");
        assert!(shifted_ops.is_empty());
    }

    fn final_guard_provenance(
        source_form: &str,
        target_text: &str,
        target_start: usize,
    ) -> LibraryRuleApplication {
        LibraryRuleApplication {
            source_form: source_form.to_string(),
            target_text: target_text.to_string(),
            source_kind: LibraryRuleSourceKind::ExplicitReplacement,
            language_scope: Some("en".to_string()),
            start: 0,
            end: source_form.len(),
            target_start,
            target_end: target_start + target_text.len(),
        }
    }

    #[test]
    fn test_final_guard_does_not_double_an_applied_multiword_target() {
        let provenance = vec![final_guard_provenance("acme", "Acme Inc", 0)];
        let (guarded, ops) =
            apply_final_restoration_guard("Acme Inc called", &provenance, false, false);
        assert_eq!(guarded, "Acme Inc called");
        assert!(ops.is_empty());

        let provenance = vec![final_guard_provenance("inc", "Acme Inc", 0)];
        let (guarded, ops) =
            apply_final_restoration_guard("Acme Inc called", &provenance, false, false);
        assert_eq!(guarded, "Acme Inc called");
        assert!(ops.is_empty());

        let shifted = vec![final_guard_provenance("acme", "Acme Inc", 0)];
        let (guarded, ops) =
            apply_final_restoration_guard("well, Acme Inc called", &shifted, false, false);
        assert_eq!(guarded, "well, Acme Inc called");
        assert!(ops.is_empty());
    }

    #[test]
    fn test_final_guard_does_not_report_an_already_correct_casing_rule() {
        for (source, target) in [("react", "React"), ("acme", "ACME")] {
            let provenance = vec![final_guard_provenance(source, target, 0)];
            let (guarded, ops) =
                apply_final_restoration_guard(target, &provenance, false, false);
            assert_eq!(guarded, target);
            assert!(ops.is_empty(), "{source} must not emit a no-op guard");
        }

        let provenance = vec![final_guard_provenance("react", "React", 6)];
        let (guarded, ops) =
            apply_final_restoration_guard("well, react", &provenance, false, false);
        assert_eq!(guarded, "well, React");
        assert_eq!(ops.len(), 1);
    }

    #[test]
    fn test_final_guard_still_restores_a_reverted_source_when_target_appears_elsewhere() {
        let provenance = vec![final_guard_provenance("acme", "Acme Inc", 0)];
        let (guarded, ops) = apply_final_restoration_guard(
            "acme called after Acme Inc",
            &provenance,
            false,
            false,
        );
        assert_eq!(guarded, "Acme Inc called after Acme Inc");
        assert_eq!(ops.len(), 1);
    }

    #[test]
    fn test_final_guard_restores_after_position_shift() {
        // Simulates AI formatting that prepended "well, " and reverted the
        // library casing, shifting the term off its recorded offset
        // (target_start == 0). The guard must still restore it rather than
        // silently no-op'ing.
        let provenance = vec![LibraryRuleApplication {
            source_form: "voice typer".to_string(),
            target_text: "Voicetypr".to_string(),
            source_kind: LibraryRuleSourceKind::ExplicitReplacement,
            language_scope: Some("en".to_string()),
            start: 0,
            end: 11,
            target_start: 0,
            target_end: 9,
        }];

        let (guarded, ops) =
            apply_final_restoration_guard("well, voice typer", &provenance, false, false);
        assert_eq!(guarded, "well, Voicetypr");
        assert_eq!(ops.len(), 1);
        assert_eq!(ops[0].kind, WritingOperationKind::FinalGuard);

        // An out-of-range recorded offset (beyond the text) is left untouched:
        // the fallback only fires for plausible in-text positions, so synthetic
        // or inconsistent provenance never over-substitutes.
        let out_of_range = vec![LibraryRuleApplication {
            source_form: "voice typer".to_string(),
            target_text: "Voicetypr".to_string(),
            source_kind: LibraryRuleSourceKind::ExplicitReplacement,
            language_scope: Some("en".to_string()),
            start: 0,
            end: 11,
            target_start: 50,
            target_end: 59,
        }];
        let (untouched, untouched_ops) =
            apply_final_restoration_guard("well, voice typer", &out_of_range, false, false);
        assert_eq!(untouched, "well, voice typer");
        assert!(untouched_ops.is_empty());
    }

    #[test]
    fn test_final_guard_skips_protected_tokens() {
        let url_provenance = vec![LibraryRuleApplication {
            source_form: "foo".to_string(),
            target_text: "bar".to_string(),
            source_kind: LibraryRuleSourceKind::ExplicitReplacement,
            language_scope: Some("en".to_string()),
            start: 0,
            end: 3,
            target_start: 20,
            target_end: 23,
        }];
        let (url_text, url_ops) =
            apply_final_restoration_guard("https://example.com/foo", &url_provenance, false, false);
        assert_eq!(url_text, "https://example.com/foo");
        assert!(url_ops.is_empty());

        let email_provenance = vec![LibraryRuleApplication {
            source_form: "foo".to_string(),
            target_text: "bar".to_string(),
            source_kind: LibraryRuleSourceKind::ExplicitReplacement,
            language_scope: Some("en".to_string()),
            start: 0,
            end: 3,
            target_start: 5,
            target_end: 8,
        }];
        let (email_text, email_ops) =
            apply_final_restoration_guard("user@foo.com", &email_provenance, false, false);
        assert_eq!(email_text, "user@foo.com");
        assert!(email_ops.is_empty());

        let fused_prefix = vec![LibraryRuleApplication {
            source_form: "acme".to_string(),
            target_text: "Acme Inc".to_string(),
            source_kind: LibraryRuleSourceKind::ExplicitReplacement,
            language_scope: Some("en".to_string()),
            start: 0,
            end: 4,
            target_start: 0,
            target_end: 8,
        }];
        let (fused_text, fused_ops) =
            apply_final_restoration_guard("Acme Inc2", &fused_prefix, false, false);
        assert_eq!(fused_text, "Acme Inc2");
        assert!(fused_ops.is_empty());

        let fused_suffix = vec![LibraryRuleApplication {
            source_form: "inc".to_string(),
            target_text: "Acme Inc".to_string(),
            source_kind: LibraryRuleSourceKind::ExplicitReplacement,
            language_scope: Some("en".to_string()),
            start: 0,
            end: 3,
            target_start: 2,
            target_end: 10,
        }];
        let (suffix_text, suffix_ops) =
            apply_final_restoration_guard("toAcme Inc", &fused_suffix, false, false);
        assert_eq!(suffix_text, "toAcme Inc");
        assert!(suffix_ops.is_empty());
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
