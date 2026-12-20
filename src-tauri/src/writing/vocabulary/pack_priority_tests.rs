use super::test_support::{custom_word, pack_priority_settings};
use super::{
    compile_context_for_target, compile_deepgram_keyterms, compile_parakeet_custom_vocabulary,
    compile_soniox_context, compile_whisper_initial_prompt_for_settings, with_whisper_style_hint,
    ProviderContextTarget, WHISPER_STYLE_HINT,
};
use crate::writing::{smart_formatting_ai_context, WritingSettings};

mod tests {
    use super::*;
    #[test]
    fn engine_vocabularies_put_personal_terms_before_pack_terms() {
        let settings = pack_priority_settings();

        let parakeet = compile_parakeet_custom_vocabulary(&settings, Some("de-AT"));
        assert_eq!(parakeet[0].text, "CorrectedTerm");
        assert_eq!(parakeet[1].text, "PersonalTerm");
        assert_eq!(parakeet[2].text, ".NET");
        assert!(parakeet.iter().any(|term| term.text == "Kubernetes"));

        let deepgram = compile_deepgram_keyterms(&settings, Some("de-AT"));
        assert_eq!(deepgram[0], "CorrectedTerm");
        assert_eq!(deepgram[1], "correct me");
        assert_eq!(deepgram[2], "PersonalTerm");
        assert_eq!(deepgram[3], "personal spoken");
        assert_eq!(deepgram[4], ".NET");
        assert!(deepgram.len() <= 100);

        let soniox = compile_soniox_context(&settings, Some("de-AT")).unwrap();
        assert_eq!(soniox.terms[0], "CorrectedTerm");
        assert_eq!(soniox.terms[1], "PersonalTerm");
        assert_eq!(soniox.terms[2], ".NET");
    }

    #[test]
    fn ai_and_whisper_contexts_include_pack_terms_after_personal_terms() {
        let settings = pack_priority_settings();

        let smart = smart_formatting_ai_context(&settings, Some("de-AT")).unwrap();
        let personal = smart.find("PersonalTerm").unwrap();
        let corrected = smart.find("CorrectedTerm").unwrap();
        let pack = smart.find("ABGB").unwrap();
        assert!(corrected < personal && personal < pack);
        assert!(smart.contains("Kubernetes"));

        let whisper = compile_context_for_target(
            &settings,
            Some("de-AT"),
            ProviderContextTarget::WhisperInitialPrompt,
        )
        .unwrap();
        let personal = whisper.find("PersonalTerm").unwrap();
        let corrected = whisper.find("CorrectedTerm").unwrap();
        let spoken = whisper.find("personal spoken").unwrap();
        let pack = whisper.find("ABGB").unwrap();
        assert!(corrected < personal && personal < spoken && spoken < pack);
    }

    #[test]
    fn personal_spelling_shadows_the_same_pack_term_case_insensitively() {
        let settings = WritingSettings {
            custom_words: vec![custom_word("grundbuch", None, Some("de"), true)],
            enabled_dictionary_packs: vec!["legal-de".to_string()],
            ..WritingSettings::default()
        };

        let terms = compile_parakeet_custom_vocabulary(&settings, Some("de"));
        assert_eq!(terms[0].text, "grundbuch");
        assert!(!terms.iter().any(|term| term.text == "Grundbuch"));
    }

    #[test]
    fn pack_terms_follow_language_scope_in_engine_vocabularies() {
        let settings = WritingSettings {
            enabled_dictionary_packs: vec!["legal-de".to_string(), "legal-en".to_string()],
            ..WritingSettings::default()
        };

        let german = compile_deepgram_keyterms(&settings, Some("de-AT"));
        assert!(german.contains(&"ABGB".to_string()));
        assert!(!german.contains(&"CCPA".to_string()));

        let english = compile_deepgram_keyterms(&settings, Some("en-GB"));
        assert!(!english.contains(&"ABGB".to_string()));
        assert!(english.contains(&"CCPA".to_string()));
    }

    #[test]
    fn deepgram_keeps_personal_spoken_forms_ahead_of_pack_terms() {
        let custom_words = (0..60)
            .map(|index| {
                custom_word(
                    &format!("personal{index}"),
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

        let terms = compile_deepgram_keyterms(&settings, Some("en"));
        assert_eq!(terms.len(), 100);
        assert_eq!(terms[0], "personal0");
        assert_eq!(terms[1], "spoken0");
        assert_eq!(terms[98], "personal53");
        assert_eq!(terms[99], "spoken53");
        assert!(!terms.iter().any(|term| term == "indemnification"));
    }

    #[test]
    fn unknown_pack_ids_are_ignored_by_engine_vocabularies() {
        let settings = WritingSettings {
            enabled_dictionary_packs: vec!["unknown-pack".to_string()],
            ..WritingSettings::default()
        };
        assert!(compile_deepgram_keyterms(&settings, Some("en")).is_empty());
        assert!(compile_parakeet_custom_vocabulary(&settings, Some("en")).is_empty());
    }

    #[test]
    fn whisper_prompt_keeps_whole_pack_terms_and_english_style_hint_headroom() {
        let settings = WritingSettings {
            enabled_dictionary_packs: vec!["legal-en".to_string(), "software-dev".to_string()],
            ..WritingSettings::default()
        };
        let max_bytes = ProviderContextTarget::WhisperInitialPrompt
            .capabilities()
            .max_bytes;
        let prompt = compile_context_for_target(
            &settings,
            Some("en"),
            ProviderContextTarget::WhisperInitialPrompt,
        )
        .unwrap();
        assert!(prompt.ends_with('.'));
        let with_hint = with_whisper_style_hint(Some(prompt), Some("en"), max_bytes).unwrap();
        assert!(with_hint.starts_with(WHISPER_STYLE_HINT));
        assert!(with_hint.len() <= max_bytes);
        assert!(with_hint.ends_with('.'));
    }

    #[test]
    fn whisper_initial_prompt_for_settings_combines_pack_terms_and_style_hint() {
        let settings = WritingSettings {
            enabled_dictionary_packs: vec!["software-dev".to_string()],
            ..WritingSettings::default()
        };
        let max_bytes = ProviderContextTarget::WhisperInitialPrompt
            .capabilities()
            .max_bytes;
        let prompt = compile_whisper_initial_prompt_for_settings(&settings, Some("en")).unwrap();
        assert!(prompt.starts_with(WHISPER_STYLE_HINT));
        assert!(prompt.contains("Kubernetes"));
        assert!(prompt.len() <= max_bytes);
        assert!(prompt.ends_with('.'));
    }
}
