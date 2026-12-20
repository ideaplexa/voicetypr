use crate::writing::{CustomWord, TextReplacementRule, WritingSettings};

pub(super) fn custom_word(
    phrase: &str,
    spoken_form: Option<&str>,
    language: Option<&str>,
    enabled: bool,
) -> CustomWord {
    CustomWord {
        scope: Default::default(),
        source: Default::default(),
        phrase: phrase.to_string(),
        spoken_form: spoken_form.map(str::to_string),
        language: language.map(str::to_string),
        enabled,
    }
}

pub(super) fn build_ai_context(
    custom_words: &[CustomWord],
    transcript_language: Option<&str>,
) -> Option<String> {
    let settings = WritingSettings {
        custom_words: custom_words.to_vec(),
        ..WritingSettings::default()
    };
    crate::writing::smart_formatting_ai_context(&settings, transcript_language)
}

pub(super) fn pack_priority_settings() -> WritingSettings {
    WritingSettings {
        custom_words: vec![custom_word(
            "PersonalTerm",
            Some("personal spoken"),
            Some("de"),
            true,
        )],
        replacements: vec![TextReplacementRule {
            from: "correct me".to_string(),
            to: "CorrectedTerm".to_string(),
            language: Some("de".to_string()),
            enabled: true,
        }],
        enabled_dictionary_packs: vec!["legal-de".to_string(), "software-dev".to_string()],
        ..WritingSettings::default()
    }
}
