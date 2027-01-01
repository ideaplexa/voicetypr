use super::test_support::custom_word;
use super::{
    compile_parakeet_custom_vocabulary, parakeet_vocabulary_for_model,
    parakeet_vocabulary_for_request,
};
use crate::parakeet::messages::ParakeetVocabularyTerm;
use crate::writing::{Snippet, TextReplacementRule, WritingSettings};

mod tests {
    use super::*;
    #[test]
    fn parakeet_vocabulary_compiled_on_every_os() {
        let settings = WritingSettings {
            custom_words: vec![custom_word("Voicetypr", None, Some("en"), true)],
            ..WritingSettings::default()
        };
        for model in [
            "parakeet-ultra",
            "parakeet-tdt-0.6b-v3",
            "parakeet-tdt-0.6b-v2",
        ] {
            let terms = parakeet_vocabulary_for_model(&settings, model, Some("en"));
            assert_eq!(terms.len(), 1);
            assert_eq!(terms[0].text, "Voicetypr");
        }
        for model in [
            "large-v3",
            "parakeet-unified-640ms",
            "parakeet-ctc-110m",
            "",
        ] {
            assert!(parakeet_vocabulary_for_model(&settings, model, Some("en")).is_empty());
        }
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn coreml_caps_scoped_spellings_before_native_bias() {
        let settings = WritingSettings {
            custom_words: (0..35)
                .map(|i| custom_word(&format!("Name{i}"), Some("alias"), None, true))
                .collect(),
            enabled_dictionary_packs: vec!["legal-de".into()],
            ..WritingSettings::default()
        };
        for model in ["parakeet-ultra", "parakeet-tdt-0.6b-v3"] {
            let terms = parakeet_vocabulary_for_model(&settings, model, Some("de"));
            assert_eq!(terms.len(), 25);
            assert!(terms
                .iter()
                .all(|t| t.aliases.is_empty() && t.text.starts_with("Name")));
        }
    }

    #[test]
    fn parakeet_request_vocabulary_is_exact_or_falls_back_to_personal_then_packs() {
        use tauri_plugin_store::StoreExt;

        let app = tauri::test::mock_builder()
            .plugin(tauri_plugin_store::Builder::default().build())
            .build(tauri::test::mock_context(tauri::test::noop_assets()))
            .unwrap();
        let handle = app.handle();
        let explicit = vec![ParakeetVocabularyTerm {
            text: "ExplicitTerm".into(),
            aliases: Vec::new(),
        }];
        let exact = parakeet_vocabulary_for_request(
            handle,
            "parakeet-tdt-0.6b-v2",
            Some("en"),
            Some(&explicit),
            None,
        );
        assert_eq!(exact.len(), 1);
        assert_eq!(exact[0].text, "ExplicitTerm");
        assert!(exact[0].aliases.is_empty());
        assert!(parakeet_vocabulary_for_request(
            handle,
            "parakeet-tdt-0.6b-v3",
            Some("en"),
            Some(&[]),
            None
        )
        .is_empty());
        assert!(parakeet_vocabulary_for_request(
            handle,
            "large-v3",
            Some("en"),
            Some(&explicit),
            None
        )
        .is_empty());

        let settings = WritingSettings {
            custom_words: vec![custom_word(
                "PersonalTerm",
                Some("spoken name"),
                Some("de"),
                true,
            )],
            enabled_dictionary_packs: vec!["legal-de".into()],
            ..WritingSettings::default()
        };
        let store = handle.store("settings").unwrap();
        store.set("writing_settings", serde_json::to_value(&settings).unwrap());
        let terms = parakeet_vocabulary_for_request(
            handle,
            "parakeet-tdt-0.6b-v2",
            Some("de-AT"),
            None,
            None,
        );
        assert_eq!(terms[0].text, "PersonalTerm");
        assert!(terms.iter().any(|term| term.text == "ABGB"));
        #[cfg(target_os = "macos")]
        for model in ["parakeet-ultra", "parakeet-tdt-0.6b-v3"] {
            let scoped = |explicit| {
                parakeet_vocabulary_for_request(handle, model, Some("de-AT"), explicit, None)
            };
            store.set("labs_parakeet_vocabulary_bias", false);
            assert!(scoped(None).is_empty());
            assert!(scoped(Some(&terms)).is_empty());
            store.set("labs_parakeet_vocabulary_bias", true);
            for filtered in [scoped(None), scoped(Some(&terms))] {
                assert_eq!(filtered.len(), 1);
                assert_eq!(filtered[0].text, "PersonalTerm");
                assert!(filtered[0].aliases.is_empty());
            }
            assert!(scoped(Some(&[])).is_empty());
            assert!(scoped(Some(&explicit)).is_empty());
            store.delete("labs_parakeet_vocabulary_bias");
        }
    }

    #[test]
    fn test_compile_parakeet_custom_vocabulary_includes_enabled_words_only() {
        let settings = WritingSettings {
            custom_words: vec![
                custom_word("Voicetypr", Some("voice typer"), Some("en"), true),
                custom_word("DisabledTerm", Some("disabled term"), Some("en"), false),
            ],
            ..WritingSettings::default()
        };

        let terms = compile_parakeet_custom_vocabulary(&settings, Some("en"));
        assert_eq!(terms.len(), 1);
        assert_eq!(terms[0].text, "Voicetypr");
        assert_eq!(terms[0].aliases, vec!["voice typer"]);
    }

    #[test]
    fn test_compile_parakeet_custom_vocabulary_honors_language_scope() {
        let settings = WritingSettings {
            custom_words: vec![
                custom_word("Voicetypr", None, Some("en"), true),
                custom_word("TermeFrançais", None, Some("fr"), true),
                custom_word("GlobalTerm", None, None, true),
            ],
            ..WritingSettings::default()
        };

        let terms = compile_parakeet_custom_vocabulary(&settings, Some("en"));
        let texts: Vec<&str> = terms.iter().map(|term| term.text.as_str()).collect();
        assert_eq!(texts, vec!["GlobalTerm", "Voicetypr"]);
    }

    #[test]
    fn test_compile_parakeet_custom_vocabulary_drops_short_or_empty_phrases() {
        let settings = WritingSettings {
            custom_words: vec![
                custom_word("AI", Some("artificial intelligence"), Some("en"), true),
                custom_word("  ", Some("blank"), Some("en"), true),
                custom_word("Tauri", None, Some("en"), true),
            ],
            ..WritingSettings::default()
        };

        let terms = compile_parakeet_custom_vocabulary(&settings, Some("en"));
        assert_eq!(terms.len(), 1);
        assert_eq!(terms[0].text, "Tauri");
    }

    #[test]
    fn test_compile_parakeet_custom_vocabulary_alias_rules() {
        let settings = WritingSettings {
            custom_words: vec![
                custom_word("React", Some("react"), Some("en"), true),
                custom_word("Voicetypr", Some(" voice typer "), Some("en"), true),
                custom_word("Tauri", Some("   "), Some("en"), true),
            ],
            ..WritingSettings::default()
        };

        let terms = compile_parakeet_custom_vocabulary(&settings, Some("en"));
        assert!(terms[0].aliases.is_empty());
        assert_eq!(terms[2].aliases, vec!["voice typer"]);
        assert!(terms[1].aliases.is_empty());
    }

    #[test]
    fn test_compile_parakeet_custom_vocabulary_dedupes_terms_and_aliases() {
        let settings = WritingSettings {
            custom_words: vec![
                custom_word("Voicetypr", Some("voice typer"), Some("en"), true),
                custom_word("voicetypr", Some("voice type her"), Some("en"), true),
                custom_word("Voicetypr", Some("VOICE TYPER"), Some("en"), true),
            ],
            ..WritingSettings::default()
        };

        let terms = compile_parakeet_custom_vocabulary(&settings, Some("en"));
        assert_eq!(terms.len(), 1);
        assert_eq!(terms[0].text, "Voicetypr");
        assert_eq!(terms[0].aliases, vec!["voice typer", "voice type her"]);
    }

    #[test]
    fn test_compile_parakeet_custom_vocabulary_strips_control_chars() {
        let settings = WritingSettings {
            custom_words: vec![custom_word(
                " Voice\0typr\n ",
                Some("voice\ttyp\0er"),
                Some("en"),
                true,
            )],
            ..WritingSettings::default()
        };

        let terms = compile_parakeet_custom_vocabulary(&settings, Some("en"));
        assert_eq!(terms[0].text, "Voicetypr");
        assert_eq!(terms[0].aliases, vec!["voicetyper"]);
    }

    #[test]
    fn test_compile_parakeet_custom_vocabulary_uses_replacements_but_not_snippets() {
        let settings = WritingSettings {
            replacements: vec![TextReplacementRule {
                from: "voice typer".to_string(),
                to: "Voicetypr".to_string(),
                language: Some("en".to_string()),
                enabled: true,
            }],
            snippets: vec![Snippet {
                trigger: "sig".to_string(),
                body: "Signature".to_string(),
                language: Some("en".to_string()),
                enabled: true,
                preserve_literal: true,
            }],
            ..WritingSettings::default()
        };

        let terms = compile_parakeet_custom_vocabulary(&settings, Some("en"));
        assert_eq!(terms.len(), 1);
        assert_eq!(terms[0].text, "Voicetypr");
        assert_eq!(terms[0].aliases, vec!["voice typer"]);
        assert!(!terms.iter().any(|term| term.text == "Signature"));
    }
}
