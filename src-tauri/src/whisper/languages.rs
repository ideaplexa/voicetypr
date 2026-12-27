// Whisper supported languages
// Based on OpenAI Whisper's tokenizer.py and official documentation
// These are all the languages that Whisper models can handle

pub use voicetypr_core::languages::{is_language_supported, SUPPORTED_LANGUAGES};

/// Get the language name for a given code
#[cfg(test)]
pub fn get_language_name(code: &str) -> Option<&'static str> {
    SUPPORTED_LANGUAGES.get(code).map(|lang| lang.name)
}

/// Validate and normalize a language code
/// Returns the validated code or "en" as default
pub fn validate_language(code: Option<&str>) -> &'static str {
    match code {
        Some(lang_code) => {
            if is_language_supported(lang_code) {
                // Find the static str in our map to return a 'static reference
                SUPPORTED_LANGUAGES
                    .get(lang_code)
                    .map(|lang| lang.code)
                    .unwrap_or("en")
            } else {
                log::warn!(
                    "Invalid language code '{}', defaulting to English",
                    lang_code
                );
                "en"
            }
        }
        None => "en", // Default to English
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_language_support() {
        assert!(is_language_supported("en"));
        assert!(!is_language_supported("auto")); // Auto-detect removed
        assert!(is_language_supported("zh"));
        assert!(!is_language_supported("xyz"));
        assert!(!is_language_supported(""));
    }

    #[test]
    fn test_validate_language() {
        assert_eq!(validate_language(Some("en")), "en");
        assert_eq!(validate_language(Some("auto")), "en"); // Auto-detect removed, defaults to English
        assert_eq!(validate_language(Some("invalid")), "en");
        assert_eq!(validate_language(None), "en");
    }

    #[test]
    fn test_get_language_name() {
        assert_eq!(get_language_name("en"), Some("English"));
        assert_eq!(get_language_name("zh"), Some("Chinese"));
        assert_eq!(get_language_name("invalid"), None);
    }
}
