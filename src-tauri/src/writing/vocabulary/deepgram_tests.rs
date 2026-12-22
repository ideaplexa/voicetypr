use super::compile_deepgram_keyterms;
use super::test_support::custom_word;
use crate::writing::WritingSettings;

mod tests {
    use super::*;
    #[test]
    fn test_compile_deepgram_keyterms_includes_enabled_language_matching_phrases() {
        let settings = WritingSettings {
            custom_words: vec![
                custom_word("Voicetypr", Some("voice typer"), Some("en"), true),
                custom_word("DisabledTerm", None, Some("en"), false),
                custom_word("TermeFrançais", None, Some("fr"), true),
            ],
            ..WritingSettings::default()
        };

        let terms = compile_deepgram_keyterms(&settings, Some("en"));

        assert_eq!(
            terms,
            vec!["Voicetypr".to_string(), "voice typer".to_string()]
        );
    }

    #[test]
    fn test_compile_deepgram_keyterms_emits_spoken_forms_as_separate_terms() {
        let settings = WritingSettings {
            custom_words: vec![custom_word("shadcn/ui", Some("shad cn"), Some("en"), true)],
            ..WritingSettings::default()
        };

        let terms = compile_deepgram_keyterms(&settings, Some("en"));

        assert_eq!(terms, vec!["shadcn/ui".to_string(), "shad cn".to_string()]);
    }

    #[test]
    fn test_compile_deepgram_keyterms_dedupes_case_insensitively() {
        let settings = WritingSettings {
            custom_words: vec![
                custom_word("Tauri", Some("tauri"), Some("en"), true),
                custom_word("TAURI", Some("TAURI"), Some("en"), true),
            ],
            ..WritingSettings::default()
        };

        let terms = compile_deepgram_keyterms(&settings, Some("en"));

        assert_eq!(terms, vec!["Tauri".to_string()]);
    }

    #[test]
    fn test_compile_deepgram_keyterms_strips_control_chars() {
        let settings = WritingSettings {
            custom_words: vec![custom_word(
                "Tau\tri",
                Some("tori\nbreak"),
                Some("en"),
                true,
            )],
            ..WritingSettings::default()
        };

        let terms = compile_deepgram_keyterms(&settings, Some("en"));

        assert_eq!(terms, vec!["Tauri".to_string(), "toribreak".to_string()]);
    }

    #[test]
    fn test_compile_deepgram_keyterms_is_empty_when_no_dictionary() {
        assert!(compile_deepgram_keyterms(&WritingSettings::default(), Some("en")).is_empty());
    }

    #[test]
    fn test_compile_deepgram_keyterms_caps_at_hundred_terms() {
        let mut custom_words = Vec::new();
        for index in 0..150 {
            // Each word yields two keyterms: its phrase and its spoken form.
            custom_words.push(custom_word(
                &format!("term{index}"),
                Some(&format!("spoken{index}")),
                Some("en"),
                true,
            ));
        }
        let settings = WritingSettings {
            custom_words,
            ..WritingSettings::default()
        };

        let terms = compile_deepgram_keyterms(&settings, Some("en"));

        assert_eq!(terms.len(), 100);
        // Each ranked canonical term is immediately followed by its spoken form (whole-entry fitting).
        assert_eq!(terms[0], "term0");
        assert_eq!(terms[1], "spoken0");
        assert_eq!(terms[98], "term142");
        assert_eq!(terms[99], "spoken142");
    }

    #[test]
    fn oversized_multi_word_dictionary_stays_within_token_budget_in_priority_order() {
        let custom_words = (0..120)
            .map(|index| {
                custom_word(
                    &format!("alpha beta gamma delta epsilon zeta{index:03}"),
                    None,
                    Some("en"),
                    true,
                )
            })
            .collect::<Vec<_>>();
        let settings = WritingSettings {
            custom_words,
            ..WritingSettings::default()
        };
        let input_tokens: usize = settings
            .custom_words
            .iter()
            .map(|word| crate::writing::vocabulary::deepgram::keyterm_token_count(&word.phrase))
            .sum();
        assert!(input_tokens > 450);

        let terms = compile_deepgram_keyterms(&settings, Some("en"));
        let emitted_tokens: usize = terms
            .iter()
            .map(|term| crate::writing::vocabulary::deepgram::keyterm_token_count(term))
            .sum();

        assert!(emitted_tokens <= 450);
        assert!(!terms.is_empty());
        assert!(terms.len() < 100);
        assert_eq!(terms[0], "alpha beta gamma delta epsilon zeta000");
        assert!(terms.windows(2).all(|pair| pair[0] <= pair[1]));
    }

    #[test]
    fn keyterm_token_estimator_is_conservative_on_cjk_punctuation_camelcase_and_long_terms() {
        // 20 CJK characters must not collapse into 1 token.
        let cjk = "音声認識テスト用の長い日本語フレーズ二十文字";
        assert!(crate::writing::vocabulary::deepgram::keyterm_token_count(cjk) >= 20);
        // Punctuation-heavy code terms count separators instead of dropping them.
        assert!(crate::writing::vocabulary::deepgram::keyterm_token_count("foo::bar::baz") >= 5);
        assert!(crate::writing::vocabulary::deepgram::keyterm_token_count("C++") >= 3);
        // camelCase / digit transitions count subword boundaries.
        assert!(
            crate::writing::vocabulary::deepgram::keyterm_token_count("VoiceTyprV2Engine") >= 4
        );
        // A single 2,000-char alphanumeric term exceeds the 450-token budget and is dropped.
        let giant = "a".repeat(2_000);
        assert!(crate::writing::vocabulary::deepgram::keyterm_token_count(&giant) > 450);
        let settings = WritingSettings {
            custom_words: vec![
                custom_word(&giant, None, Some("en"), true),
                custom_word("Tauri", None, Some("en"), true),
            ],
            ..WritingSettings::default()
        };
        assert_eq!(
            compile_deepgram_keyterms(&settings, Some("en")),
            vec!["Tauri"]
        );
    }

    #[test]
    fn short_terms_fit_well_within_the_token_budget() {
        let settings = WritingSettings {
            custom_words: vec![
                custom_word("Tauri", None, Some("en"), true),
                custom_word("shadcn ui", None, Some("en"), true),
            ],
            ..WritingSettings::default()
        };

        let terms = compile_deepgram_keyterms(&settings, Some("en"));
        let emitted_tokens: usize = terms
            .iter()
            .map(|term| crate::writing::vocabulary::deepgram::keyterm_token_count(term))
            .sum();

        assert_eq!(terms.len(), 2);
        assert!(emitted_tokens <= 10);
    }

    #[test]
    fn deepgram_fits_whole_entries_without_orphan_spoken_forms() {
        let oversized = "X".repeat(7_600);
        let settings = WritingSettings {
            custom_words: vec![
                custom_word(&oversized, Some("short alias"), Some("en"), true),
                custom_word("ValidTerm", Some("valid alias"), Some("en"), true),
            ],
            ..WritingSettings::default()
        };
        let terms = compile_deepgram_keyterms(&settings, Some("en"));
        assert!(!terms.iter().any(|t| t == "short alias"));
        assert_eq!(terms, vec!["ValidTerm", "valid alias"]);
    }
}
