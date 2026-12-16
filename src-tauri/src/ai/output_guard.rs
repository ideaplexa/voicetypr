//! Desktop compatibility path for the portable text guard.
pub use transcript_text::guard::*;

pub(crate) fn long_for_language(text: &str, language: Option<&str>) -> bool {
    if language
        .and_then(transcript_text::scripts::IndicLanguage::from_language_code)
        .is_some()
    {
        long_unpunctuated(&transcript_text::scripts::fold(text))
    } else {
        long_unpunctuated(text)
    }
}

pub(crate) fn check_for_language(
    input: &str,
    output: &str,
    language: Option<&str>,
    terms: &str,
    author: Author,
) -> Result<(), OutputGuardReason> {
    if language
        .and_then(transcript_text::scripts::IndicLanguage::from_language_code)
        .is_some()
    {
        check_indic(input, output, terms, author)
    } else {
        check_with_terms(input, output, false, terms, author)
    }
}

#[cfg(test)]
mod tests {
    use super::check_clean_dictation;

    #[test]
    fn known_terms_exclude_context_instructions() {
        let prompt = super::super::prompts::build_enhancement_prompt(
            Some("kubectl, Voicetypr"),
            &super::super::prompts::EnhancementOptions::default_for_ai_enabled(true),
            Some("en"),
        ) + super::super::context_reference::CONTEXT_REFERENCE_INSTRUCTIONS;
        assert_eq!(
            super::super::prompts::known_terms(&prompt),
            "kubectl, Voicetypr"
        );
    }

    #[test]
    #[ignore = "requires the licensed private real-speech replay directory"]
    fn clean_guard_replays_seen_real_speech() {
        let path =
            std::env::var_os("VOICETYPR_CLEAN_CONTRACT_REPLAY").expect("private replay configured");
        let path = std::path::Path::new(&path);
        #[derive(serde::Deserialize)]
        struct Pair {
            input: String,
            forced_reply: String,
        }
        let count = |file, n| {
            let rows =
                std::fs::read_to_string(path.join(file)).expect("private real-speech replay");
            assert_eq!(rows.lines().count(), n);
            rows.lines()
                .filter(|row| {
                    let pair: Pair = serde_json::from_str(row).expect("valid pair");
                    check_clean_dictation(&pair.input, &pair.forced_reply).is_err()
                })
                .count()
        };
        assert_eq!(count("critical.jsonl", 71), 71);
        assert!(count("safe.jsonl", 108) <= 16);
    }
}
