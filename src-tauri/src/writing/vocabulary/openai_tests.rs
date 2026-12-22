use super::compile_openai_keywords;
use super::test_support::{custom_word, pack_priority_settings};
use crate::writing::WritingSettings;

mod tests {
    use super::*;

    #[test]
    fn compile_openai_keywords_includes_spoken_forms_after_their_canonical() {
        let settings = WritingSettings {
            custom_words: vec![
                custom_word("Voicetypr", Some("voice typer"), Some("en"), true),
                custom_word("DisabledTerm", None, Some("en"), false),
                custom_word("TermeFrançais", None, Some("fr"), true),
            ],
            ..WritingSettings::default()
        };

        let terms = compile_openai_keywords(&settings, Some("en"));

        assert_eq!(terms, vec!["Voicetypr", "voice typer"]);
    }

    #[test]
    fn compile_openai_keywords_dedupes_case_insensitively_and_strips_controls() {
        let settings = WritingSettings {
            custom_words: vec![
                custom_word("Tauri", Some("tauri"), Some("en"), true),
                custom_word("TAURI", Some("TAURI"), Some("en"), true),
            ],
            ..WritingSettings::default()
        };
        assert_eq!(
            compile_openai_keywords(&settings, Some("en")),
            vec!["Tauri"]
        );

        let settings = WritingSettings {
            custom_words: vec![custom_word(
                "Tau\tri",
                Some("tori\nbreak"),
                Some("en"),
                true,
            )],
            ..WritingSettings::default()
        };
        assert_eq!(
            compile_openai_keywords(&settings, Some("en")),
            vec!["Tauri", "toribreak"]
        );
    }

    #[test]
    fn compile_openai_keywords_is_empty_without_matching_vocabulary() {
        assert!(compile_openai_keywords(&WritingSettings::default(), Some("en")).is_empty());
        let settings = WritingSettings {
            custom_words: vec![custom_word("TermeFrançais", None, Some("fr"), true)],
            ..WritingSettings::default()
        };
        assert!(compile_openai_keywords(&settings, Some("en")).is_empty());
    }

    #[test]
    fn openai_keywords_keep_personal_entries_before_pack_terms() {
        let terms = compile_openai_keywords(&pack_priority_settings(), Some("de-AT"));

        assert_eq!(terms[0], "CorrectedTerm");
        assert_eq!(terms[1], "correct me");
        assert_eq!(terms[2], "PersonalTerm");
        assert_eq!(terms[3], "personal spoken");
        assert_eq!(terms[4], ".NET");
    }

    #[test]
    fn compile_openai_keywords_caps_at_two_hundred_whole_entries() {
        let custom_words = (0..150)
            .map(|index| {
                custom_word(
                    &format!("term{index}"),
                    Some(&format!("spoken{index}")),
                    Some("en"),
                    true,
                )
            })
            .collect();
        let settings = WritingSettings {
            custom_words,
            enabled_dictionary_packs: vec!["legal-en".to_string()],
            ..WritingSettings::default()
        };

        let terms = compile_openai_keywords(&settings, Some("en"));

        assert_eq!(terms.len(), 200);
        assert!(terms
            .iter()
            .all(|term| term.starts_with("term") || term.starts_with("spoken")));
        for pair in terms.chunks_exact(2) {
            let suffix = pair[0].strip_prefix("term").unwrap();
            assert_eq!(pair[1], format!("spoken{suffix}"));
        }
    }

    #[test]
    fn compile_openai_keywords_drops_overlong_terms_and_keeps_priority_order() {
        let oversized = format!("{}é", "x".repeat(100));
        let settings = WritingSettings {
            custom_words: vec![
                custom_word(&oversized, None, Some("en"), true),
                custom_word("First", None, Some("en"), true),
                custom_word("Second", None, Some("en"), true),
            ],
            ..WritingSettings::default()
        };

        assert_eq!(
            compile_openai_keywords(&settings, Some("en")),
            vec!["First", "Second"]
        );
    }

    #[test]
    fn compile_openai_keywords_respects_total_byte_budget_in_priority_order() {
        let mut custom_words = (0..39)
            .map(|index| custom_word(&format!("{:0>100}", index), None, Some("en"), true))
            .collect::<Vec<_>>();
        custom_words.push(custom_word(&"é".repeat(100), None, Some("en"), true));
        custom_words.push(custom_word("Third", None, Some("en"), true));
        let settings = WritingSettings {
            custom_words,
            ..WritingSettings::default()
        };

        let terms = compile_openai_keywords(&settings, Some("en"));

        assert_eq!(terms.len(), 40);
        assert!(terms[..39].iter().all(|term| term.len() == 100));
        assert_eq!(terms[39], "Third");
        assert_eq!(terms.iter().map(String::len).sum::<usize>(), 3_905);
    }

    #[test]
    fn compile_openai_keywords_never_orphans_a_spoken_form() {
        let oversized = "x".repeat(101);
        let settings = WritingSettings {
            custom_words: vec![
                custom_word(&oversized, Some("short alias"), Some("en"), true),
                custom_word("ValidTerm", Some("valid alias"), Some("en"), true),
            ],
            ..WritingSettings::default()
        };

        assert_eq!(
            compile_openai_keywords(&settings, Some("en")),
            vec!["ValidTerm", "valid alias"]
        );
    }
}
