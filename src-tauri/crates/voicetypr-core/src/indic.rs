//! Indic output preferences. Final delivery only: the recognizer result, timed
//! words and AI accounting are deliberately outside this stage.
use serde::{Deserialize, Serialize};
use transcript_text::scripts::{
    digit, protected_ranges, IndicLanguage as Language, IndicPolishIntent, Target,
};

use crate::abbreviations::ABBREVIATIONS;
use crate::writing_record::{AppliedWritingOperation, WritingOperationKind, WritingWarning};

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

impl IndicOutputSettings {
    fn rule(self, language: Language) -> IndicOutputRule {
        match language {
            Language::Bn => self.bn,
            Language::Hi => self.hi,
            Language::Ur => self.ur,
        }
    }
}

impl IndicOutputRule {
    fn assisted(self) -> bool {
        self.script != IndicScript::AsRecognized
            || self.english_terms == IndicEnglishTerms::KeepLatin
    }
}

pub fn own_provider(run: bool, builtin: bool, local: bool, translating: bool) -> bool {
    run && !builtin && !local && !translating
}

pub fn intent(
    settings: IndicOutputSettings,
    code: &str,
    own: bool,
    protected_terms: impl FnOnce() -> Vec<String>,
) -> Option<IndicPolishIntent> {
    let language = Language::from_language_code(code)?;
    let rule = settings.rule(language);
    own.then(|| IndicPolishIntent {
        language,
        target: match rule.script {
            IndicScript::Native => Some(Target::Native),
            IndicScript::Romanized => Some(Target::Romanized),
            IndicScript::AsRecognized => None,
        },
        keep_latin: rule.english_terms == IndicEnglishTerms::KeepLatin,
        terms: if rule.assisted() {
            protected_terms()
        } else {
            Vec::new()
        },
    })
}

fn sentence_dot(before: &str, after: &str) -> bool {
    let next = after.trim_start_matches(['"', '\'', '”', '’', ')', ']', '»']);
    if !next.is_empty() && !next.starts_with(char::is_whitespace) {
        return false;
    }
    if before.ends_with('.') {
        return false;
    }
    let word = before
        .split_whitespace()
        .next_back()
        .unwrap_or("")
        .trim_start_matches(['"', '\'', '“', '‘', '(', '[']);
    if word.is_empty()
        || word.ends_with('.')
        || ABBREVIATIONS.contains(&word.to_ascii_lowercase().as_str())
    {
        return false;
    }
    if word.chars().count() == 1 && word.starts_with(char::is_alphabetic) {
        return false;
    }
    if word.chars().all(|c| digit(c).is_some()) {
        let trimmed = before.trim_end();
        let numeric_item = trimmed[..trimmed.len() - word.len()]
            .rsplit('\n')
            .next()
            .is_none_or(|s| s.trim().is_empty());
        if numeric_item {
            return false;
        }
    }
    !(word.contains('.')
        && word
            .split('.')
            .all(|s| s.chars().count() == 1 && s.starts_with(char::is_alphabetic)))
}

#[derive(Default)]
struct Glyphs {
    digits: Vec<(usize, char)>,
    stops: Vec<(usize, char)>,
}
fn scan(text: &str, lang: Language, terms: &[String]) -> Glyphs {
    let mut ranges = protected_ranges(text, terms).into_iter().peekable();
    let mut glyphs = Glyphs::default();
    for (i, c) in text.char_indices() {
        while ranges.peek().is_some_and(|r| r.end <= i) {
            ranges.next();
        }
        if ranges.peek().is_some_and(|r| r.contains(&i)) {
            continue;
        }
        if digit(c).is_some() && (c.is_ascii_digit() || lang.contains(c)) {
            glyphs.digits.push((i, c));
        } else if c == lang.stop() || (c == '.' && sentence_dot(&text[..i], &text[i + 1..])) {
            glyphs.stops.push((i, c));
        }
    }
    glyphs
}

// A mixed take has no uniform preference to restore.
fn flipped(before: &[(usize, char)], after: &[(usize, char)]) -> Option<bool> {
    let native = !before.first()?.1.is_ascii();
    (before.iter().all(|(_, c)| c.is_ascii() != native)
        && !after.is_empty()
        && after.iter().all(|(_, c)| c.is_ascii() == native))
    .then_some(native)
}

fn enforce(
    text: &str,
    lang: Language,
    rule: IndicOutputRule,
    terms: &[String],
    recognized: Option<&str>,
) -> String {
    let found = scan(text, lang, terms);
    let original = recognized.map(|s| scan(s, lang, terms));
    let native_digits = match rule.numerals {
        IndicNumerals::Native => Some(true),
        IndicNumerals::Latin => Some(false),
        IndicNumerals::AsRecognized => original
            .as_ref()
            .and_then(|o| flipped(&o.digits, &found.digits)),
    };
    let native_stop = match rule.punctuation {
        IndicPunctuation::Native => Some(true),
        IndicPunctuation::FullStop => Some(false),
        IndicPunctuation::AsRecognized => original
            .as_ref()
            .and_then(|o| flipped(&o.stops, &found.stops)),
    };
    let mut edits = Vec::new();
    if let Some(native) = native_digits {
        let zero = if native { lang.zero() } else { '0' };
        for (i, c) in found.digits {
            let new = char::from_u32(zero as u32 + digit(c).unwrap()).unwrap();
            if new != c {
                edits.push((i, c, new));
            }
        }
    }
    if let Some(native) = native_stop {
        for (i, c) in found.stops {
            edits.push((i, c, if native { lang.stop() } else { '.' }));
        }
    }
    edits.sort_unstable();
    let mut result = String::with_capacity(text.len());
    let mut start = 0;
    for (i, c, new) in edits {
        result.push_str(&text[start..i]);
        if new == lang.stop() || c == lang.stop() {
            result.truncate(result.trim_end_matches(' ').len());
        }
        result.push(new);
        start = i + c.len_utf8();
    }
    result.push_str(&text[start..]);
    result
}

pub struct Delivery<'a> {
    pub code: &'a str,
    pub settings: IndicOutputSettings,
    pub recognized: Option<&'a str>,
    pub attempted: bool,
    pub failed: bool,
}

impl Delivery<'_> {
    pub fn apply(
        self,
        text: &mut String,
        operations: &mut Vec<AppliedWritingOperation>,
        warnings: &mut Vec<WritingWarning>,
        protected_terms: impl FnOnce() -> Vec<String>,
    ) {
        let Some(lang) = Language::from_language_code(self.code) else {
            return;
        };
        let rule = self.settings.rule(lang);
        if rule.assisted() && (!self.attempted || self.failed) {
            let (code, message) = if self.attempted {
                (
                    "indic_script_rejected",
                    "Polish could not safely apply the requested script. Kept the recognized wording.",
                )
            } else {
                (
                    "indic_script_unavailable",
                    "Script and English term preferences require your own Polish provider on a same-language take without speaker labels.",
                )
            };
            warnings.push(WritingWarning {
                code: code.into(),
                message: message.into(),
            });
        }
        if self.recognized.is_none()
            && rule.numerals == IndicNumerals::AsRecognized
            && rule.punctuation == IndicPunctuation::AsRecognized
        {
            return;
        }
        let result = enforce(text, lang, rule, &protected_terms(), self.recognized);
        if result != *text {
            *text = result;
            operations.push(AppliedWritingOperation {
                kind: WritingOperationKind::IndicOutput,
                detail: "Applied language output preferences".into(),
            });
        }
    }
}

#[cfg(test)]
mod tests;
