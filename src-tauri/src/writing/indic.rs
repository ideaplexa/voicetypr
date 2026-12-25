//! Final delivery only. The recognizer result, timed words and AI accounting
//! are deliberately outside this stage.
use super::{
    format::{protected_terms, ABBREVIATIONS},
    settings::*,
};
use transcript_text::scripts::{
    digit, protected_ranges, IndicLanguage as Language, IndicPolishIntent, Target,
};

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

pub(super) fn own_provider(run: bool, builtin: bool, local: bool, translating: bool) -> bool {
    run && !builtin && !local && !translating
}

pub(super) fn intent(
    settings: &WritingSettings,
    code: &str,
    own: bool,
) -> Option<IndicPolishIntent> {
    let language = Language::from_language_code(code)?;
    let rule = settings.indic_output.rule(language);
    own.then(|| IndicPolishIntent {
        language,
        target: match rule.script {
            IndicScript::Native => Some(Target::Native),
            IndicScript::Romanized => Some(Target::Romanized),
            IndicScript::AsRecognized => None,
        },
        keep_latin: rule.english_terms == IndicEnglishTerms::KeepLatin,
        terms: if rule.assisted() {
            protected_terms(settings, Some(code))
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

pub(super) struct Delivery<'a> {
    pub code: &'a str,
    pub settings: &'a WritingSettings,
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
    ) {
        let Some(lang) = Language::from_language_code(self.code) else {
            return;
        };
        let rule = self.settings.indic_output.rule(lang);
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
        let result = enforce(
            text,
            lang,
            rule,
            &protected_terms(self.settings, Some(self.code)),
            self.recognized,
        );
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
