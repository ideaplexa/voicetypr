use super::test_support::{custom_word, pack_priority_settings};
use super::{compile_assemblyai_rest_keyterms, compile_assemblyai_ws_keyterms};
use crate::cloud_stt::assemblyai::{DEFAULT_MODEL, UNIVERSAL_2_MODEL};
use crate::writing::WritingSettings;

mod tests {
    use super::*;

    #[test]
    fn assemblyai_keyterms_include_spoken_forms_after_their_canonical() {
        let settings = WritingSettings {
            custom_words: vec![
                custom_word("Voicetypr", Some("voice typer"), Some("en"), true),
                custom_word("DisabledTerm", None, Some("en"), false),
                custom_word("TermeFrançais", None, Some("fr"), true),
            ],
            ..WritingSettings::default()
        };

        assert_eq!(
            compile_assemblyai_ws_keyterms(&settings, Some("en")),
            vec!["Voicetypr", "voice typer"]
        );
        assert_eq!(
            compile_assemblyai_rest_keyterms(&settings, Some("en"), DEFAULT_MODEL),
            vec!["Voicetypr", "voice typer"]
        );
    }

    #[test]
    fn assemblyai_keyterms_dedupe_case_insensitively_and_strip_controls() {
        let settings = WritingSettings {
            custom_words: vec![
                custom_word("Tauri", Some("tauri"), Some("en"), true),
                custom_word("TAURI", Some("TAURI"), Some("en"), true),
                custom_word("Tau\tri", Some("tori\nbreak"), Some("en"), true),
            ],
            ..WritingSettings::default()
        };

        assert_eq!(
            compile_assemblyai_ws_keyterms(&settings, Some("en")),
            vec!["Tauri", "toribreak"]
        );

        let settings = WritingSettings {
            custom_words: vec![
                custom_word("Tauri", Some("tauri"), Some("en"), true),
                custom_word("TAURI", Some("TAURI"), Some("en"), true),
            ],
            ..WritingSettings::default()
        };
        assert_eq!(
            compile_assemblyai_ws_keyterms(&settings, Some("en")),
            vec!["Tauri"]
        );
    }

    #[test]
    fn assemblyai_keyterms_keep_personal_entries_before_pack_terms() {
        let ws = compile_assemblyai_ws_keyterms(&pack_priority_settings(), Some("de-AT"));
        assert_eq!(ws[0], "CorrectedTerm");
        assert_eq!(ws[1], "correct me");
        assert_eq!(ws[2], "PersonalTerm");
        assert_eq!(ws[3], "personal spoken");
        assert_eq!(ws[4], ".NET");
    }

    #[test]
    fn ws_keyterms_cap_at_one_hundred_without_splitting_an_entry() {
        let custom_words = (0..75)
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
            ..WritingSettings::default()
        };

        let terms = compile_assemblyai_ws_keyterms(&settings, Some("en"));

        assert_eq!(terms.len(), 100);
        for pair in terms.chunks_exact(2) {
            let suffix = pair[0].strip_prefix("term").unwrap();
            assert_eq!(pair[1], format!("spoken{suffix}"));
        }
    }

    #[test]
    fn ws_keyterms_drop_overlong_entries_by_character_count() {
        let oversized = format!("{}é", "x".repeat(50));
        let settings = WritingSettings {
            custom_words: vec![
                custom_word(&oversized, Some("short alias"), Some("en"), true),
                custom_word("ValidTerm", Some("valid alias"), Some("en"), true),
            ],
            ..WritingSettings::default()
        };

        assert_eq!(
            compile_assemblyai_ws_keyterms(&settings, Some("en")),
            vec!["ValidTerm", "valid alias"]
        );
    }

    #[test]
    fn ws_keyterms_drop_a_whole_entry_when_any_spoken_form_is_overlong() {
        let oversized = "x".repeat(51);
        let settings = WritingSettings {
            custom_words: vec![
                custom_word("ValidTerm", Some(&oversized), Some("en"), true),
                custom_word("NextTerm", None, Some("en"), true),
            ],
            ..WritingSettings::default()
        };

        assert_eq!(
            compile_assemblyai_ws_keyterms(&settings, Some("en")),
            vec!["NextTerm"]
        );
    }

    #[test]
    fn rest_keyterms_drop_phrases_over_six_words() {
        let settings = WritingSettings {
            custom_words: vec![
                custom_word("one two three four five six", None, Some("en"), true),
                custom_word("one two three four five six seven", None, Some("en"), true),
                custom_word("valid", None, Some("en"), true),
            ],
            ..WritingSettings::default()
        };

        assert_eq!(
            compile_assemblyai_rest_keyterms(&settings, Some("en"), DEFAULT_MODEL),
            vec!["one two three four five six", "valid"]
        );
    }

    #[test]
    fn rest_keyterms_enforce_model_word_budgets_with_multi_word_phrases() {
        let custom_words = (0..250)
            .map(|index| custom_word(&format!("alpha{index} beta{index}"), None, Some("en"), true))
            .collect();
        let settings = WritingSettings {
            custom_words,
            ..WritingSettings::default()
        };

        let default_terms = compile_assemblyai_rest_keyterms(&settings, Some("en"), DEFAULT_MODEL);
        assert_eq!(default_terms.len(), 250);
        let universal_2 =
            compile_assemblyai_rest_keyterms(&settings, Some("en"), UNIVERSAL_2_MODEL);
        assert_eq!(universal_2.len(), 100);
        assert_eq!(
            universal_2
                .iter()
                .map(|term| term.split_whitespace().count())
                .sum::<usize>(),
            200
        );
    }

    #[test]
    fn rest_keyterm_word_budget_never_splits_a_spoken_form_entry() {
        let custom_words = (0..60)
            .map(|index| {
                custom_word(
                    &format!("term{index} canonical"),
                    Some(&format!("term{index} spoken")),
                    Some("en"),
                    true,
                )
            })
            .collect();
        let settings = WritingSettings {
            custom_words,
            ..WritingSettings::default()
        };

        let terms = compile_assemblyai_rest_keyterms(&settings, Some("en"), UNIVERSAL_2_MODEL);

        assert_eq!(terms.len(), 100);
        for pair in terms.chunks_exact(2) {
            let suffix = pair[0]
                .strip_prefix("term")
                .and_then(|rest| rest.strip_suffix(" canonical"))
                .unwrap();
            assert_eq!(pair[1], format!("term{suffix} spoken"));
        }
    }

    #[test]
    fn rest_keyterms_clamp_to_universal_2_budget_when_fallback_may_run() {
        let custom_words = (0..250)
            .map(|index| custom_word(&format!("alpha{index} beta{index}"), None, None, true))
            .collect();
        let settings = WritingSettings {
            custom_words,
            ..WritingSettings::default()
        };

        // Explicit 3.7 language gets the 1,000-word budget.
        assert_eq!(
            compile_assemblyai_rest_keyterms(&settings, Some("en"), DEFAULT_MODEL).len(),
            250
        );
        // Non-3.7 languages (e.g. Bengali, Polish) and auto/unknown clamp to
        // Universal-2's 200-word budget because `[assemblyai-stt-3-7, universal-2]`
        // can execute on Universal-2.
        for language in [Some("bn"), Some("pl"), None] {
            let terms = compile_assemblyai_rest_keyterms(&settings, language, DEFAULT_MODEL);
            assert_eq!(terms.len(), 100, "language={language:?}");
            assert_eq!(
                terms
                    .iter()
                    .map(|term| term.split_whitespace().count())
                    .sum::<usize>(),
                200
            );
        }
        // Unknown model IDs also fall back conservatively to 200 words.
        assert_eq!(
            compile_assemblyai_rest_keyterms(&settings, Some("en"), "unknown-model").len(),
            100
        );
    }
}
