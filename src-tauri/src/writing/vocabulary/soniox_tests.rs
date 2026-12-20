use super::compile_soniox_context;
use super::soniox::{fit_soniox_context, SONIOX_CONTEXT_MAX_BYTES};
use super::test_support::custom_word;
use crate::writing::{CustomWord, Snippet, TextReplacementRule, WritingSettings};

mod tests {
    use super::*;
    #[test]
    fn test_compile_soniox_context_includes_only_enabled_language_matching_terms() {
        let settings = WritingSettings {
            custom_words: vec![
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
                    phrase: "DisabledTerm".to_string(),
                    spoken_form: None,
                    language: Some("en".to_string()),
                    enabled: false,
                },
                CustomWord {
                    scope: Default::default(),
                    source: Default::default(),
                    phrase: "TermeFrançais".to_string(),
                    spoken_form: None,
                    language: Some("fr".to_string()),
                    enabled: true,
                },
            ],
            replacements: vec![TextReplacementRule {
                from: "react".to_string(),
                to: "React".to_string(),
                language: Some("en".to_string()),
                enabled: true,
            }],
            ..WritingSettings::default()
        };

        let context = compile_soniox_context(&settings, Some("en")).unwrap();

        assert_eq!(
            context.terms,
            vec!["React".to_string(), "Voicetypr".to_string()]
        );
        assert!(!context.terms.iter().any(|term| term == "DisabledTerm"));
        assert!(!context.terms.iter().any(|term| term == "TermeFrançais"));
        assert!(!context.terms.iter().any(|term| term == "voice typer"));
    }

    #[test]
    fn test_compile_soniox_context_puts_spoken_forms_and_sources_in_text() {
        let settings = WritingSettings {
            custom_words: vec![CustomWord {
                scope: Default::default(),
                source: Default::default(),
                phrase: "Voicetypr".to_string(),
                spoken_form: Some("voice typer".to_string()),
                language: Some("en".to_string()),
                enabled: true,
            }],
            replacements: vec![TextReplacementRule {
                from: "voice type her".to_string(),
                to: "Voicetypr".to_string(),
                language: Some("en".to_string()),
                enabled: true,
            }],
            ..WritingSettings::default()
        };

        let context = compile_soniox_context(&settings, Some("en")).unwrap();
        let text = context.text.unwrap();

        assert!(text.contains("voice typer -> Voicetypr"));
        assert!(text.contains("voice type her -> Voicetypr"));
        assert!(!context.terms.contains(&"voice typer".to_string()));
        assert!(!context.terms.contains(&"voice type her".to_string()));
    }

    #[test]
    fn test_compile_soniox_context_excludes_snippets() {
        let settings = WritingSettings {
            custom_words: vec![CustomWord {
                scope: Default::default(),
                source: Default::default(),
                phrase: "Voicetypr".to_string(),
                spoken_form: None,
                language: Some("en".to_string()),
                enabled: true,
            }],
            snippets: vec![Snippet {
                trigger: "insert secret".to_string(),
                body: "private snippet body".to_string(),
                language: Some("en".to_string()),
                enabled: true,
                preserve_literal: true,
            }],
            ..WritingSettings::default()
        };

        let context = compile_soniox_context(&settings, Some("en")).unwrap();
        let serialized = serde_json::to_string(&context).unwrap();

        assert!(!serialized.contains("insert secret"));
        assert!(!serialized.contains("private snippet body"));
    }

    #[test]
    fn test_compile_soniox_context_strips_nul_bytes() {
        let settings = WritingSettings {
            custom_words: vec![CustomWord {
                scope: Default::default(),
                source: Default::default(),
                phrase: "Voice\0typr".to_string(),
                spoken_form: Some("voice \0typer".to_string()),
                language: Some("en".to_string()),
                enabled: true,
            }],
            replacements: vec![TextReplacementRule {
                from: "voice type\0 her".to_string(),
                to: "Voice\0typr".to_string(),
                language: Some("en".to_string()),
                enabled: true,
            }],
            ..WritingSettings::default()
        };

        let context = compile_soniox_context(&settings, Some("en")).unwrap();
        let serialized = serde_json::to_string(&context).unwrap();

        assert!(!serialized.contains('\0'));
        assert!(context.terms.contains(&"Voicetypr".to_string()));
        assert!(context.text.unwrap().contains("voice typer -> Voicetypr"));
    }

    #[test]
    fn test_compile_soniox_context_returns_none_for_empty_or_mismatched_language() {
        let settings = WritingSettings {
            custom_words: vec![CustomWord {
                scope: Default::default(),
                source: Default::default(),
                phrase: "TermeFrançais".to_string(),
                spoken_form: None,
                language: Some("fr".to_string()),
                enabled: true,
            }],
            ..WritingSettings::default()
        };

        assert!(compile_soniox_context(&settings, Some("en")).is_none());
        assert!(compile_soniox_context(&WritingSettings::default(), Some("en")).is_none());
    }

    #[test]
    fn test_compile_soniox_context_prunes_oversized_context_safely() {
        let long_term = "x".repeat(500);
        let mut custom_words = Vec::new();
        for index in 0..30 {
            custom_words.push(CustomWord {
                scope: Default::default(),
                source: Default::default(),
                phrase: format!("{long_term}_{index}"),
                spoken_form: Some(format!("spoken {index}")),
                language: Some("en".to_string()),
                enabled: true,
            });
        }

        let settings = WritingSettings {
            custom_words,
            replacements: vec![TextReplacementRule {
                from: "voice type her".to_string(),
                to: "Voicetypr".to_string(),
                language: Some("en".to_string()),
                enabled: true,
            }],
            ..WritingSettings::default()
        };

        let unpruned = fit_soniox_context(&settings, Some("en"), usize::MAX).unwrap();
        assert!(serde_json::to_vec(&unpruned).unwrap().len() > SONIOX_CONTEXT_MAX_BYTES);

        let context = compile_soniox_context(&settings, Some("en")).unwrap();
        let serialized = serde_json::to_vec(&context).unwrap();

        assert!(serialized.len() <= SONIOX_CONTEXT_MAX_BYTES);
        let parsed: serde_json::Value = serde_json::from_slice(&serialized).unwrap();
        assert!(parsed.is_object());
        assert!(context.text.is_some());
        assert!(context.terms.len() < unpruned.terms.len());
    }

    #[test]
    fn soniox_prunes_pack_terms_before_personal_spoken_form_context() {
        let long_term = "p".repeat(4_200);
        let settings = WritingSettings {
            custom_words: vec![custom_word(
                &long_term,
                Some("spoken personal"),
                Some("en"),
                true,
            )],
            enabled_dictionary_packs: vec!["legal-en".to_string()],
            ..WritingSettings::default()
        };
        let unpruned = fit_soniox_context(&settings, Some("en"), usize::MAX).unwrap();
        assert!(serde_json::to_vec(&unpruned).unwrap().len() > SONIOX_CONTEXT_MAX_BYTES);

        let context = compile_soniox_context(&settings, Some("en")).unwrap();
        assert!(serde_json::to_vec(&context).unwrap().len() <= SONIOX_CONTEXT_MAX_BYTES);
        assert_eq!(context.terms.first(), Some(&long_term));
        assert!(context.terms.len() < unpruned.terms.len());
        assert!(context
            .text
            .as_deref()
            .is_some_and(|text| text.contains("spoken personal")));
    }
}
