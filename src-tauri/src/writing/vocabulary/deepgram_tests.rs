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

    fn estimated_tokens(term: &str) -> usize {
        term.split(|ch: char| !ch.is_alphanumeric())
            .filter(|part| !part.is_empty())
            .count()
            .max(1)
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
            .map(|word| estimated_tokens(&word.phrase))
            .sum();
        assert!(input_tokens > 500);

        let terms = compile_deepgram_keyterms(&settings, Some("en"));
        let emitted_tokens: usize = terms.iter().map(|term| estimated_tokens(term)).sum();

        assert!(emitted_tokens <= 500);
        assert_eq!(terms.len(), 83);
        assert_eq!(terms[0], "alpha beta gamma delta epsilon zeta000");
        assert_eq!(terms[82], "alpha beta gamma delta epsilon zeta082");
        assert!(terms.windows(2).all(|pair| pair[0] <= pair[1]));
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
        let emitted_tokens: usize = terms.iter().map(|term| estimated_tokens(term)).sum();

        assert_eq!(terms.len(), 2);
        assert_eq!(emitted_tokens, 3);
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
