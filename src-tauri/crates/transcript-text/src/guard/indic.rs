use super::{
    check_with_terms, is_question, normalize, numbers, starts_with_refusal_or_commentary, Author,
    OutputGuardReason as Reason, META_SIGNALS,
};
use crate::scripts::{fold, protected_ranges, IndicLanguage, IndicPolishIntent, Target};
use regex::Regex;
use std::sync::LazyLock;

pub fn check_indic(input: &str, output: &str, terms: &str, author: Author) -> Result<(), Reason> {
    let (a, b) = (fold(input), fold(output));
    check_with_terms(&a, &b, false, terms, author)
}

fn split_protected<'a>(text: &'a str, terms: &[String]) -> (Vec<&'a str>, String) {
    let mut protected = Vec::new();
    let mut prose = String::new();
    let mut start = 0;
    for span in protected_ranges(text, terms) {
        prose.push_str(&text[start..span.start]);
        prose.push(' ');
        start = span.end;
        protected.push(&text[span]);
    }
    prose.push_str(&text[start..]);
    (protected, prose)
}

// A conservative phonetic cross-check, not a transliterator. Require the
// consonants to follow the same order, allowing aspirates and vowel variants.
fn sounds(word: &str, lang: IndicLanguage) -> String {
    let mut key = String::new();
    for c in word.chars().map(|c| c.to_ascii_lowercase()) {
        let sound = match c {
            'ক' | 'খ' | 'क' | 'ख' | 'ک' | 'ق' | 'خ' | 'q' | 'k' => 'k',
            'গ' | 'ঘ' | 'ग' | 'घ' | 'گ' | 'غ' | 'g' => 'g',
            'চ' | 'ছ' | 'च' | 'छ' | 'چ' | 'c' => 'c',
            'জ' | 'ঝ' | 'য' | 'ज' | 'झ' | 'ج' | 'j' => 'j',
            'ট' | 'ঠ' | 'ত' | 'থ' | 'ट' | 'ठ' | 'त' | 'थ' | 'ٹ' | 'ت' | 'ط' | 't' => {
                't'
            }
            'ড' | 'ঢ' | 'দ' | 'ধ' | 'ड' | 'ढ' | 'द' | 'ध' | 'د' | 'ڈ' | 'ض' | 'd' => {
                'd'
            }
            'ং' | 'ঙ' => {
                key.push('n');
                'g'
            }
            'ন' | 'ণ' | 'ঞ' | 'न' | 'ण' | 'ं' | 'ں' | 'ن' | 'n' => 'n',
            'প' | 'प' | 'پ' | 'p' => 'p',
            'ফ' | 'फ' | 'ف' | 'f' => 'f',
            'ব' | 'ভ' | 'ब' | 'भ' | 'ب' | 'b' => 'b',
            'ম' | 'म' | 'م' | 'm' => 'm',
            'র' | 'ড়' | 'ঢ়' | 'र' | 'ر' | 'ڑ' | 'r' => 'r',
            'ল' | 'ल' | 'ل' | 'l' => 'l',
            'শ' | 'ষ' | 'স' | 'श' | 'ष' | 'स' | 'س' | 'ص' | 'ش' | 'ث' | 's' => 's',
            'ز' | 'ذ' | 'ظ' | 'z' => 'z',
            'ह' | 'হ' | 'ہ' | 'ح' | 'h' if key.is_empty() => 'h',
            'v' | 'w' if lang == IndicLanguage::Bn => 'b',
            'व' | 'v' | 'w' => 'v',
            _ => continue,
        };
        if !key.ends_with(sound) {
            key.push(sound);
        }
    }
    key
}

fn final_vowel_matches(native: &str, roman: &str, lang: IndicLanguage) -> bool {
    let Some(last) = native.chars().next_back() else {
        return true;
    };
    let end = roman.chars().next_back();
    let ends_vowel = matches!(end, Some('a' | 'e' | 'i' | 'o' | 'u' | 'y'));
    match last {
        'া' | 'ा' => matches!(end, Some('a')),
        'ি' | 'ী' | 'ि' | 'ी' => matches!(end, Some('i' | 'e' | 'y')),
        'ু' | 'ূ' | 'ु' | 'ू' => matches!(end, Some('u' | 'o')),
        'ে' | 'ৈ' | 'े' | 'ै' => matches!(end, Some('e' | 'a' | 'i' | 'y')),
        'ো' | 'ৌ' | 'ो' | 'ौ' => matches!(end, Some('o' | 'u')),
        'অ' | 'আ' | 'ই' | 'ঈ' | 'উ' | 'ঊ' | 'এ' | 'ঐ' | 'ও' | 'ঔ' | 'अ' | 'आ' | 'इ' | 'ई' | 'उ'
        | 'ऊ' | 'ए' | 'ऐ' | 'ओ' | 'औ' => ends_vowel,
        _ if lang == IndicLanguage::Hi => !ends_vowel,
        _ if lang == IndicLanguage::Bn => !ends_vowel || matches!(end, Some('o')),
        _ => true,
    }
}

fn equivalent(native: &str, latin: &str, lang: IndicLanguage) -> bool {
    let roman = latin.to_ascii_lowercase();
    match native {
        "না" => roman == "na",
        "नहीं" | "نہیں" => matches!(roman.as_str(), "nahin" | "nahi" | "nehin" | "nai"),
        "আমি" => roman == "ami",
        "میں" | "मैं" => matches!(roman.as_str(), "main" | "mein" | "mai" | "me"),
        "ہے" | "है" => matches!(roman.as_str(), "hai" | "he"),
        _ => {
            sounds(native, lang) == sounds(latin, lang) && final_vowel_matches(native, &roman, lang)
        }
    }
}

fn sentence_marks(text: &str) -> Vec<char> {
    let folded = fold(text);
    let chars: Vec<char> = folded.chars().collect();
    let mut marks = Vec::new();
    let mut i = 0;
    while i < chars.len() {
        match chars[i] {
            '!' | '?' => marks.push(chars[i]),
            '。' => {
                marks.push('.');
                while i + 1 < chars.len() && chars[i + 1] == '。' {
                    i += 1;
                }
            }
            '.' => {
                let mut j = i;
                while j + 1 < chars.len() && chars[j + 1] == '.' {
                    j += 1;
                }
                if j > i {
                    marks.push('…');
                    i = j;
                } else {
                    let prev_digit = i > 0 && chars[i - 1].is_ascii_digit();
                    let next_digit = i + 1 < chars.len() && chars[i + 1].is_ascii_digit();
                    if !(prev_digit && next_digit) {
                        marks.push('.');
                    }
                }
            }
            _ => {}
        }
        i += 1;
    }
    marks
}

static WORD: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"[\p{L}\p{M}]+").unwrap());

fn words(text: &str) -> Vec<&str> {
    WORD.find_iter(text).map(|m| m.as_str()).collect()
}

fn negations(text: &str) -> usize {
    words(text)
        .into_iter()
        .filter(|w| {
            matches!(
                w.to_ascii_lowercase().as_str(),
                "না" | "नहीं" | "نہیں" | "na" | "nahin" | "nahi" | "nehin" | "nai"
            )
        })
        .count()
}

fn check_script(
    source: &str,
    result: &str,
    lang: IndicLanguage,
    target: Target,
    keep: bool,
) -> Result<(), Reason> {
    let (before, after) = (words(source), words(result));
    if target == Target::Romanized
        && after
            .iter()
            .any(|w| !w.chars().all(|c| c.is_ascii_alphabetic()))
    {
        return Err(Reason::ChangedLanguage);
    }
    if before.len() != after.len() {
        return Err(Reason::ChangedContent);
    }
    let native = |w: &str| w.chars().any(|c| lang.contains(c) && c.is_alphabetic());
    for (a, b) in before.into_iter().zip(after) {
        if a == b && !(target == Target::Romanized && native(a)) {
            continue;
        }
        let valid = match target {
            Target::Romanized => {
                native(a) && b.chars().all(|c| c.is_ascii_alphabetic()) && equivalent(a, b, lang)
            }
            Target::Native => {
                !keep
                    && a.chars().all(|c| c.is_ascii_alphabetic())
                    && native(b)
                    && equivalent(b, a, lang)
            }
        };
        if !valid {
            return Err(Reason::ChangedContent);
        }
    }
    if target == Target::Native && !native(result) && !words(source).is_empty() {
        return Err(Reason::ChangedLanguage);
    }
    if sentence_marks(source) != sentence_marks(result) {
        return Err(Reason::ChangedSentences);
    }
    Ok(())
}

pub fn check_transliterated(
    input: &str,
    output: &str,
    intent: &IndicPolishIntent,
    terms: &str,
) -> Result<(), Reason> {
    let source = normalize(input);
    let result = normalize(output);
    if META_SIGNALS
        .iter()
        .any(|s| result.contains(s) && !source.contains(s))
        || starts_with_refusal_or_commentary(output, input)
    {
        return Err(Reason::MetaReply);
    }
    let (a, b) = (fold(input), fold(output));
    let (n, m) = (a.chars().count(), b.chars().count());
    if m == 0 || m > n * 3 + 12 || n > m * 3 + 12 || (is_question(&a) && !is_question(&b)) {
        return Err(Reason::Answered);
    }
    // Do not accept changes of sign, decimal scale, time/date separators, or leading zeros as grouping.
    static VALUES: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(r"[+−-]?[0-9]+(?:[.,٬:/][0-9]+)*").unwrap());
    if numbers(&a) != numbers(&b)
        || !VALUES
            .find_iter(&a)
            .map(|m| m.as_str())
            .eq(VALUES.find_iter(&b).map(|m| m.as_str()))
    {
        return Err(Reason::ChangedNumber);
    }
    let (protected, source) = split_protected(input, &intent.terms);
    let (written, result) = split_protected(output, &intent.terms);
    if protected != written {
        return Err(Reason::ChangedContent);
    }
    if negations(&source) != negations(&result) {
        return Err(Reason::ChangedNegation);
    }
    if let Some(target) = intent.target {
        check_script(&source, &result, intent.language, target, intent.keep_latin)
    } else {
        let mut after = words(&result).into_iter();
        for word in words(&source)
            .into_iter()
            .filter(|w| w.chars().all(|c| c.is_ascii_alphabetic()))
        {
            if !after.any(|other| other == word) {
                return Err(Reason::ChangedContent);
            }
        }
        check_indic(input, output, terms, Author::Hosted)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn scoped_comparison() {
        for (a, b) in [("১০", "১১"), ("२५", "२६"), ("۱۲", "۲۱")] {
            assert_eq!(
                check_indic(a, b, "", Author::Hosted),
                Err(Reason::ChangedNumber)
            );
        }
        for (a, b) in [("10", "১০"), ("১০%", "10%"), ("দাম ১০।", "দাম 10.")]
        {
            assert_eq!(check_indic(a, b, "", Author::Hosted), Ok(()));
        }
        let sentence = "বাংলা ".repeat(34) + "শেষ। ";
        assert!(!crate::guard::long_unpunctuated(&fold(&sentence.repeat(2))));
        for (a, b) in [
            ("আজ ভালো। কাল ভালো।", "আজ ভালো কাল ভালো।"),
            ("আজ ভালো, কাল ভালো।", "আজ ভালো। কাল ভালো।"),
        ] {
            assert_eq!(
                check_indic(a, b, "", Author::BuiltIn),
                Err(Reason::ChangedSentences)
            );
        }
    }

    #[test]
    fn conversion_preserves_language_terms_and_meaning() {
        use IndicLanguage::*;
        for (language, source, roman) in [
            (Bn, "আমি API যাব না।", "Ami API jabo na."),
            (Hi, "मैं API नहीं", "Main API nahi"),
            (Ur, "میں API نہیں", "Main API nahin"),
        ] {
            let mut intent = IndicPolishIntent {
                language,
                target: Some(Target::Romanized),
                keep_latin: true,
                terms: vec![],
            };
            let check = |s: &str| check_transliterated(source, s, &intent, "");
            assert_eq!(check(roman), Ok(()));
            assert!(check(source).is_err());
            assert!(check("I will not go.").is_err());
            assert!(check(&roman.replace("API", "api")).is_err());
            assert_eq!(
                check(roman.rsplit_once(' ').unwrap().0),
                Err(Reason::ChangedNegation)
            );
            intent.target = Some(Target::Native);
            intent.keep_latin = false;
            assert_eq!(check_transliterated(roman, source, &intent, ""), Ok(()));
            assert!(check_transliterated(roman, roman, &intent, "").is_err());
        }
    }

    #[test]
    fn protected_and_answer_checks() {
        let intent = IndicPolishIntent {
            language: IndicLanguage::Bn,
            target: Some(Target::Romanized),
            keep_latin: false,
            terms: vec!["Acme".into()],
        };
        assert_eq!(check_transliterated("বাংলা", "Bangla", &intent, ""), Ok(()));
        assert_eq!(
            check_transliterated("আমি -১০", "Ami 10", &intent, ""),
            Err(Reason::ChangedNumber)
        );
        for token in [
            "API v2.1",
            "GPT-4",
            "/tmp/aa",
            "x@y.com",
            "https://x.io",
            "Acme",
            "`abc`",
            "```\nabc\n```",
        ] {
            let input = format!("আমি {token}");
            assert!(check_transliterated(&input, &format!("Ami {token}"), &intent, "").is_ok());
            assert!(check_transliterated(&input, "Ami", &intent, "").is_err());
        }
        assert_eq!(
            check_transliterated("আমি v2.1", "Ami v2.2", &intent, ""),
            Err(Reason::ChangedNumber)
        );
        assert_eq!(
            check_transliterated("আমি?", "Yes.", &intent, ""),
            Err(Reason::Answered)
        );
        assert_eq!(
            check_transliterated("আমি", "Please provide more", &intent, ""),
            Err(Reason::MetaReply)
        );
    }

    #[test]
    fn transliteration_preserves_vowels_sentence_marks_currency_and_time() {
        let hi = IndicPolishIntent {
            language: IndicLanguage::Hi,
            target: Some(Target::Romanized),
            keep_latin: true,
            terms: vec![],
        };
        assert_eq!(check_transliterated("कल", "kal", &hi, ""), Ok(()));
        assert_eq!(check_transliterated("काला", "kala", &hi, ""), Ok(()));
        assert_eq!(
            check_transliterated("कल", "kala", &hi, ""),
            Err(Reason::ChangedContent)
        );
        assert_eq!(
            check_transliterated("कल!", "kal.", &hi, ""),
            Err(Reason::ChangedSentences)
        );
        assert_eq!(
            check_transliterated("कल। कल।", "kal kal.", &hi, ""),
            Err(Reason::ChangedSentences)
        );
        assert_eq!(
            check_transliterated("कल। कल।", "kal. kal.", &hi, ""),
            Ok(())
        );
        assert_eq!(
            check_transliterated("कल ₹10", "kal 10", &hi, ""),
            Err(Reason::ChangedNumber)
        );
        assert_eq!(check_transliterated("कल ₹10", "kal ₹10", &hi, ""), Ok(()));
        assert_eq!(
            check_transliterated("कल 10:30", "kal 10 30", &hi, ""),
            Err(Reason::ChangedNumber)
        );
        assert_eq!(
            check_transliterated("कल 10:30", "kal 10:30", &hi, ""),
            Ok(())
        );

        let bn = IndicPolishIntent {
            language: IndicLanguage::Bn,
            target: Some(Target::Romanized),
            keep_latin: true,
            terms: vec![],
        };
        assert_eq!(check_transliterated("ভালো", "bhalo", &bn, ""), Ok(()));
        assert_eq!(check_transliterated("ভালো", "valo", &bn, ""), Ok(()));
        assert_eq!(
            check_transliterated("ভালো", "bala", &bn, ""),
            Err(Reason::ChangedContent)
        );
        assert_eq!(
            check_transliterated("দাম ৳৫০", "dam 50", &bn, ""),
            Err(Reason::ChangedNumber)
        );
        assert_eq!(check_transliterated("দাম ৳৫০", "dam ৳50", &bn, ""), Ok(()));
    }
}
