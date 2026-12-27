// Whisper supported languages
// Based on OpenAI Whisper's tokenizer.py and official documentation
// These are all the languages that Whisper models can handle

use std::collections::HashMap;
use std::sync::LazyLock;

#[derive(Debug, Clone)]
pub struct Language {
    pub code: &'static str,
    pub name: &'static str,
}

// All supported Whisper languages
pub static SUPPORTED_LANGUAGES: LazyLock<HashMap<&'static str, Language>> = LazyLock::new(|| {
    let languages = vec![
        Language {
            code: "en",
            name: "English",
        },
        Language {
            code: "zh",
            name: "Chinese",
        },
        Language {
            code: "de",
            name: "German",
        },
        Language {
            code: "es",
            name: "Spanish",
        },
        Language {
            code: "ru",
            name: "Russian",
        },
        Language {
            code: "ko",
            name: "Korean",
        },
        Language {
            code: "fr",
            name: "French",
        },
        Language {
            code: "ja",
            name: "Japanese",
        },
        Language {
            code: "pt",
            name: "Portuguese",
        },
        Language {
            code: "tr",
            name: "Turkish",
        },
        Language {
            code: "pl",
            name: "Polish",
        },
        Language {
            code: "ca",
            name: "Catalan",
        },
        Language {
            code: "nl",
            name: "Dutch",
        },
        Language {
            code: "ar",
            name: "Arabic",
        },
        Language {
            code: "sv",
            name: "Swedish",
        },
        Language {
            code: "it",
            name: "Italian",
        },
        Language {
            code: "id",
            name: "Indonesian",
        },
        Language {
            code: "hi",
            name: "Hindi",
        },
        Language {
            code: "fi",
            name: "Finnish",
        },
        Language {
            code: "vi",
            name: "Vietnamese",
        },
        Language {
            code: "he",
            name: "Hebrew",
        },
        Language {
            code: "uk",
            name: "Ukrainian",
        },
        Language {
            code: "el",
            name: "Greek",
        },
        Language {
            code: "ms",
            name: "Malay",
        },
        Language {
            code: "cs",
            name: "Czech",
        },
        Language {
            code: "ro",
            name: "Romanian",
        },
        Language {
            code: "da",
            name: "Danish",
        },
        Language {
            code: "hu",
            name: "Hungarian",
        },
        Language {
            code: "ta",
            name: "Tamil",
        },
        Language {
            code: "no",
            name: "Norwegian",
        },
        Language {
            code: "th",
            name: "Thai",
        },
        Language {
            code: "ur",
            name: "Urdu",
        },
        Language {
            code: "hr",
            name: "Croatian",
        },
        Language {
            code: "bg",
            name: "Bulgarian",
        },
        Language {
            code: "lt",
            name: "Lithuanian",
        },
        Language {
            code: "la",
            name: "Latin",
        },
        Language {
            code: "mi",
            name: "Maori",
        },
        Language {
            code: "ml",
            name: "Malayalam",
        },
        Language {
            code: "cy",
            name: "Welsh",
        },
        Language {
            code: "sk",
            name: "Slovak",
        },
        Language {
            code: "te",
            name: "Telugu",
        },
        Language {
            code: "fa",
            name: "Persian",
        },
        Language {
            code: "lv",
            name: "Latvian",
        },
        Language {
            code: "bn",
            name: "Bengali",
        },
        Language {
            code: "sr",
            name: "Serbian",
        },
        Language {
            code: "az",
            name: "Azerbaijani",
        },
        Language {
            code: "sl",
            name: "Slovenian",
        },
        Language {
            code: "kn",
            name: "Kannada",
        },
        Language {
            code: "et",
            name: "Estonian",
        },
        Language {
            code: "mk",
            name: "Macedonian",
        },
        Language {
            code: "br",
            name: "Breton",
        },
        Language {
            code: "eu",
            name: "Basque",
        },
        Language {
            code: "is",
            name: "Icelandic",
        },
        Language {
            code: "hy",
            name: "Armenian",
        },
        Language {
            code: "ne",
            name: "Nepali",
        },
        Language {
            code: "mn",
            name: "Mongolian",
        },
        Language {
            code: "bs",
            name: "Bosnian",
        },
        Language {
            code: "kk",
            name: "Kazakh",
        },
        Language {
            code: "sq",
            name: "Albanian",
        },
        Language {
            code: "sw",
            name: "Swahili",
        },
        Language {
            code: "gl",
            name: "Galician",
        },
        Language {
            code: "mr",
            name: "Marathi",
        },
        Language {
            code: "pa",
            name: "Punjabi",
        },
        Language {
            code: "si",
            name: "Sinhala",
        },
        Language {
            code: "km",
            name: "Khmer",
        },
        Language {
            code: "sn",
            name: "Shona",
        },
        Language {
            code: "yo",
            name: "Yoruba",
        },
        Language {
            code: "so",
            name: "Somali",
        },
        Language {
            code: "af",
            name: "Afrikaans",
        },
        Language {
            code: "oc",
            name: "Occitan",
        },
        Language {
            code: "ka",
            name: "Georgian",
        },
        Language {
            code: "be",
            name: "Belarusian",
        },
        Language {
            code: "tg",
            name: "Tajik",
        },
        Language {
            code: "sd",
            name: "Sindhi",
        },
        Language {
            code: "gu",
            name: "Gujarati",
        },
        Language {
            code: "am",
            name: "Amharic",
        },
        Language {
            code: "yi",
            name: "Yiddish",
        },
        Language {
            code: "lo",
            name: "Lao",
        },
        Language {
            code: "uz",
            name: "Uzbek",
        },
        Language {
            code: "fo",
            name: "Faroese",
        },
        Language {
            code: "ht",
            name: "Haitian Creole",
        },
        Language {
            code: "ps",
            name: "Pashto",
        },
        Language {
            code: "tk",
            name: "Turkmen",
        },
        Language {
            code: "nn",
            name: "Nynorsk",
        },
        Language {
            code: "mt",
            name: "Maltese",
        },
        Language {
            code: "sa",
            name: "Sanskrit",
        },
        Language {
            code: "lb",
            name: "Luxembourgish",
        },
        Language {
            code: "my",
            name: "Myanmar",
        },
        Language {
            code: "bo",
            name: "Tibetan",
        },
        Language {
            code: "tl",
            name: "Tagalog",
        },
        Language {
            code: "mg",
            name: "Malagasy",
        },
        Language {
            code: "as",
            name: "Assamese",
        },
        Language {
            code: "tt",
            name: "Tatar",
        },
        Language {
            code: "haw",
            name: "Hawaiian",
        },
        Language {
            code: "ln",
            name: "Lingala",
        },
        Language {
            code: "ha",
            name: "Hausa",
        },
        Language {
            code: "ba",
            name: "Bashkir",
        },
        Language {
            code: "jw",
            name: "Javanese",
        },
        Language {
            code: "su",
            name: "Sundanese",
        },
        Language {
            code: "yue",
            name: "Cantonese",
        },
    ];

    languages
        .into_iter()
        .map(|lang| (lang.code, lang))
        .collect()
});

/// Check if a language code is supported by Whisper
pub fn is_language_supported(code: &str) -> bool {
    SUPPORTED_LANGUAGES.contains_key(code)
}

/// Base code of a supported language tag, with an optional valid region.
pub fn supported_language_base(value: &str) -> Option<String> {
    let lowercase = value.trim().to_ascii_lowercase();
    let mut parts = lowercase.split(['-', '_']);
    let base = parts.next()?;
    if !is_language_supported(base) {
        return None;
    }
    if let Some(region) = parts.next() {
        let valid_region = (region.len() == 2
            && region.bytes().all(|byte| byte.is_ascii_alphabetic()))
            || (region.len() == 3 && region.bytes().all(|byte| byte.is_ascii_digit()));
        if !valid_region || parts.next().is_some() {
            return None;
        }
    }
    Some(base.to_string())
}

pub fn normalize_language_scope(value: Option<&str>) -> Option<String> {
    value.and_then(|value| {
        let trimmed = value.trim();
        if trimmed.is_empty() {
            return None;
        }
        // Preserve legacy invalid scopes instead of reinterpreting them.
        Some(supported_language_base(trimmed).unwrap_or_else(|| value.to_string()))
    })
}

/// An unscoped entry matches every language; a scoped one needs the same base.
pub fn language_scope_matches(scope: Option<&str>, transcript_language: Option<&str>) -> bool {
    match scope {
        Some(scope) => supported_language_base(scope).is_some_and(|base| {
            transcript_language
                .and_then(supported_language_base)
                .as_deref()
                == Some(base.as_str())
        }),
        None => true,
    }
}
