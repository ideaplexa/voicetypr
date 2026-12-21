use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum IndicScript {
    Native,
    Romanized,
    #[default]
    #[serde(other)]
    AsRecognized,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum IndicPunctuation {
    Native,
    FullStop,
    #[default]
    #[serde(other)]
    AsRecognized,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum IndicNumerals {
    Native,
    Latin,
    #[default]
    #[serde(other)]
    AsRecognized,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum IndicEnglishTerms {
    KeepLatin,
    #[default]
    #[serde(other)]
    AsRecognized,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(default)]
pub struct IndicOutputRule {
    pub script: IndicScript,
    pub punctuation: IndicPunctuation,
    pub numerals: IndicNumerals,
    pub english_terms: IndicEnglishTerms,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Default)]
pub struct IndicOutputSettings {
    pub bn: IndicOutputRule,
    pub hi: IndicOutputRule,
    pub ur: IndicOutputRule,
}

impl<'de> Deserialize<'de> for IndicOutputSettings {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: serde::Deserializer<'de>,
    {
        let Ok(map) =
            std::collections::BTreeMap::<String, serde_json::Value>::deserialize(deserializer)
        else {
            return Ok(Self::default());
        };
        let mut settings = Self::default();
        let mut exact = [false; 3];
        for (key, value) in map {
            let Some(lang) = transcript_text::scripts::IndicLanguage::from_language_code(&key)
            else {
                continue;
            };
            let Ok(rule) = serde_json::from_value::<IndicOutputRule>(value) else {
                continue;
            };
            let idx = match lang {
                transcript_text::scripts::IndicLanguage::Bn => 0,
                transcript_text::scripts::IndicLanguage::Hi => 1,
                transcript_text::scripts::IndicLanguage::Ur => 2,
            };
            let is_exact = matches!(key.as_str(), "bn" | "hi" | "ur");
            if is_exact || !exact[idx] {
                match lang {
                    transcript_text::scripts::IndicLanguage::Bn => settings.bn = rule,
                    transcript_text::scripts::IndicLanguage::Hi => settings.hi = rule,
                    transcript_text::scripts::IndicLanguage::Ur => settings.ur = rule,
                }
                exact[idx] = is_exact;
            }
        }
        Ok(settings)
    }
}
