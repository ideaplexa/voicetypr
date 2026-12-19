use super::{compound_number, number_words, OutputGuardReason, NUMBER_WORDS};
use regex::Regex;
use std::collections::BTreeSet;
use std::sync::LazyLock;

#[derive(Debug, PartialEq, Eq)]
enum Protected {
    Number(String),
    Letters(String),
    Identifier(String),
    Separator(char),
}

type NumberLexicon = (&'static str, BTreeSet<String>, Vec<String>);

fn digit_word(word: &str, language: &str) -> Option<usize> {
    // Indefinite articles ("un" in fr, "um" in pt) and "uno" (es/it, matching
    // guard.rs NUMBER_WORDS) are omitted so ordinary prose isn't treated as digits.
    let words: [&str; 10] = match language {
        "de" => [
            "null", "eins", "zwei", "drei", "vier", "fünf", "sechs", "sieben", "acht", "neun",
        ],
        "es" => [
            "cero", "", "dos", "tres", "cuatro", "cinco", "seis", "siete", "ocho", "nueve",
        ],
        "fr" => [
            "zéro", "", "deux", "trois", "quatre", "cinq", "six", "sept", "huit", "neuf",
        ],
        "it" => [
            "zero", "", "due", "tre", "quattro", "cinque", "sei", "sette", "otto", "nove",
        ],
        "nl" => [
            "nul", "één", "twee", "drie", "vier", "vijf", "zes", "zeven", "acht", "negen",
        ],
        "pl" => [
            "zero",
            "jeden",
            "dwa",
            "trzy",
            "cztery",
            "pięć",
            "sześć",
            "siedem",
            "osiem",
            "dziewięć",
        ],
        "pt" => [
            "zero", "", "dois", "três", "quatro", "cinco", "seis", "sete", "oito", "nove",
        ],
        "" | "en" => [
            "zero", "one", "two", "three", "four", "five", "six", "seven", "eight", "nine",
        ],
        _ => return None,
    };
    words
        .iter()
        .position(|&number| !number.is_empty() && word == number)
}

fn spoken_number(word: &str, language: &str) -> Option<usize> {
    digit_word(word, language).or_else(|| {
        if !matches!(language, "en" | "") {
            return None;
        }
        "ten eleven twelve thirteen fourteen fifteen sixteen seventeen eighteen nineteen"
            .split(' ')
            .position(|number| word == number)
            .map(|index| 10 + index)
            .or_else(|| {
                "twenty thirty forty fifty sixty seventy eighty ninety"
                    .split(' ')
                    .position(|number| word == number)
                    .map(|index| (index + 2) * 10)
            })
    })
}

fn spelled_number(words: &[&str], language: &str) -> Option<String> {
    if let Some(point) = words.iter().position(|word| *word == "point") {
        if point + 1 == words.len() || !matches!(language, "en" | "") {
            return None;
        }
        let integer = if point == 0 {
            "0".into()
        } else {
            spelled_number(&words[..point], language)?
        };
        let fraction: String = words[point + 1..]
            .iter()
            .map(|word| digit_word(word, language).map(|d| char::from(b'0' + d as u8)))
            .collect::<Option<_>>()?;
        return Some(format!("{integer}.{fraction}"));
    }
    if let Some(digits) = words
        .iter()
        .map(|word| digit_word(word, language))
        .map(|digit| digit.map(|value| char::from(b'0' + value as u8)))
        .collect::<Option<String>>()
    {
        return Some(digits);
    }
    let (mut total, mut part) = (0usize, 0usize);
    let (mut last, mut scale) = (None, usize::MAX);
    for (i, &word) in words.iter().enumerate() {
        match word {
            "and" if i > 0 && i + 1 < words.len() && last.is_none() => {}
            "hundred" if matches!(last, Some(1..=9)) && part < 10 => {
                part *= 100;
                last = None;
            }
            "thousand" | "million" | "billion" => {
                let next = match word {
                    "thousand" => 1_000,
                    "million" => 1_000_000,
                    _ => 1_000_000_000,
                };
                if part == 0 || next >= scale {
                    return None;
                }
                total = total.checked_add(part.checked_mul(next)?)?;
                part = 0;
                scale = next;
                last = None;
            }
            _ => {
                let value = spoken_number(word, language)?;
                if last.is_some_and(|prior| prior < 20 || value == 0 || value > 9) {
                    return None;
                }
                part += value;
                last = Some(value);
            }
        }
    }
    Some(total.checked_add(part)?.to_string())
}

fn separator(word: &str) -> Option<char> {
    match word {
        "dash" | "hyphen" | "-" => Some('-'),
        "slash" | "/" => Some('/'),
        "backslash" | "\\" => Some('\\'),
        "underscore" | "_" => Some('_'),
        "dot" | "." => Some('.'),
        "at" | "@" => Some('@'),
        "plus" | "+" => Some('+'),
        "colon" | ":" => Some(':'),
        "star" | "asterisk" | "*" => Some('*'),
        _ => None,
    }
}

fn acronym(word: &str) -> bool {
    word.chars().count() > 1 && word.chars().all(char::is_uppercase)
}

fn letter(word: &str) -> Option<char> {
    let mut chars = word.chars();
    let c = chars.next()?;
    (chars.next().is_none() && c.is_alphabetic()).then_some(c)
}

fn one_letter_word(c: char, language: &str) -> bool {
    let words = match language {
        "fr" => "ayà",
        "es" => "aéoyue",
        "it" => "aeiouè",
        "nl" => "u",
        "pt" => "aeoàé",
        "pl" => "aiouwz",
        _ => "aio",
    };
    c.to_lowercase().all(|c| words.contains(c))
}

fn written_identifier(word: &str) -> bool {
    word.contains(['@', '_', '/', '\\', '.', ':'])
        || word.starts_with('-') && word.chars().any(char::is_alphabetic)
        || (word.chars().any(char::is_alphabetic) && word.chars().any(char::is_numeric))
        || (word.chars().skip(1).any(char::is_uppercase) && word.chars().any(char::is_lowercase))
}

fn tokens(text: &str, language: &str) -> Vec<Protected> {
    static TOKEN: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(
            r"(?x)
        [[:alpha:]][[:alnum:]+.-]*://[^\s<>\x22]+ |
        [\p{L}\p{Nd}_.+%!-]+@[\p{L}\p{Nd}.-]+ |
        (?:[\p{L}]:[\\/]|\.{1,2}[\\/]|[~/\\])[\p{L}\p{Nd}_.+%~:/\\-]+ |
        (?:[0-9A-Fa-f]{1,4}:)+:(?:[0-9A-Fa-f]{1,4}(?::[0-9A-Fa-f]{1,4})*)? |
        ::[0-9A-Fa-f]{1,4}(?::[0-9A-Fa-f]{1,4})* |
        (?:[0-9A-Fa-f]{1,4}:){2,7}[0-9A-Fa-f]{1,4} |
        (?:^|\s)-{1,2}[\p{L}][\p{L}\p{Nd}_-]* |
        [\p{Lu}]{2,}(?:-[\p{L}\p{Nd}]+)+ |
        [\p{L}]+-(?:\p{Nd}+[\p{L}\p{Nd}]*)(?:-[\p{L}\p{Nd}]+)* |
        [+-]?\p{Nd}{1,3}(?:[,\u{a0}\u{202f}]\p{Nd}{3})+\b |
        [+-]?\p{Nd}+(?:(?:-[\p{Nd}]+)+|(?:[.,:]\p{Nd}+)+)?\b |
        [\p{L}\p{M}\p{Nd}]+(?:['’][\p{L}\p{M}]+|[._/\\][\p{L}\p{M}\p{Nd}]+)* |
        -- | [_@/+*\\]",
        )
        .expect("valid protected-token pattern")
    });
    let spans: Vec<_> = TOKEN.find_iter(text).collect();
    let words: Vec<_> = spans
        .iter()
        .map(|m| {
            m.as_str()
                .trim_start()
                .trim_end_matches(['.', ',', '!', '?', ';', ')', ']'])
        })
        .collect();
    let lower: Vec<_> = words.iter().map(|word| word.to_lowercase()).collect();
    let near = |i: usize, j: usize| {
        text[spans[i].end()..spans[j].start()]
            .chars()
            .all(|c| c.is_whitespace() || c == '-')
    };
    let strong = |i: usize| {
        acronym(words[i])
            || letter(words[i]).is_some_and(char::is_uppercase)
            || digit_word(&lower[i], language).is_some()
            || words[i].chars().any(|c| c.is_numeric())
            || written_identifier(words[i])
    };
    let technical_separator = |i: usize| {
        let word = lower[i].as_str();
        matches!(
            word,
            "underscore"
                | "backslash"
                | "slash"
                | "dash"
                | "hyphen"
                | "asterisk"
                | "*"
                | "_"
                | "@"
                | "/"
                | "\\"
        ) || matches!(word, "dot" | "plus" | "at" | "colon" | "star" | "+")
            && ((i > 0 && near(i - 1, i) && (strong(i - 1) || lower[i - 1] == word))
                || (i + 1 < words.len()
                    && near(i, i + 1)
                    && (strong(i + 1) || lower[i + 1] == word)))
    };
    let joins_identifier =
        |i: usize| matches!(lower[i].as_str(), "underscore" | "slash" | "backslash");
    let tool = |i: usize| {
        matches!(
            lower[i].as_str(),
            "npm" | "pnpm" | "yarn" | "npx" | "cargo" | "git" | "docker" | "kubectl"
        )
    };
    let mut out = Vec::new();
    let mut i = 0;
    while i < words.len() {
        let word = words[i];
        let key = lower[i].as_str();
        if key == "--" {
            out.extend([Protected::Separator('-'), Protected::Separator('-')]);
        } else if key == "double"
            && i + 1 < words.len()
            && near(i, i + 1)
            && separator(&lower[i + 1]).is_some()
        {
            let mark = separator(&lower[i + 1]).unwrap();
            out.extend([Protected::Separator(mark), Protected::Separator(mark)]);
            i += 1;
        } else if technical_separator(i) {
            out.push(Protected::Separator(separator(key).unwrap()));
        } else if word.chars().any(char::is_numeric)
            && word
                .chars()
                .all(|c| c.is_numeric() || "+-,.:\u{a0}\u{202f}".contains(c))
        {
            out.push(Protected::Number(normalize_digits(word, language)));
        } else if spoken_number(key, language).is_some()
            || key == "point"
                && matches!(language, "en" | "")
                && i + 1 < words.len()
                && near(i, i + 1)
                && digit_word(&lower[i + 1], language).is_some()
        {
            let mut end = i + 1;
            while end < words.len() && near(end - 1, end) {
                let next = lower[end].as_str();
                let continues_number = spoken_number(next, language).is_some()
                    || (matches!(language, "en" | "")
                        && matches!(
                            next,
                            "hundred" | "thousand" | "million" | "billion" | "point"
                        ))
                    || (matches!(language, "en" | "")
                        && next == "and"
                        && matches!(
                            lower[end - 1].as_str(),
                            "hundred" | "thousand" | "million" | "billion"
                        )
                        && end + 1 < words.len()
                        && near(end, end + 1)
                        && spoken_number(&lower[end + 1], language).is_some()
                        && !(end + 2 < words.len()
                            && near(end + 1, end + 2)
                            && matches!(
                                lower[end + 2].as_str(),
                                "hundred" | "thousand" | "million" | "billion"
                            )));
                if continues_number {
                    end += 1;
                } else {
                    break;
                }
            }
            while end > i + 1 && matches!(lower[end - 1].as_str(), "and" | "point") {
                end -= 1;
            }
            let group: Vec<_> = lower[i..end].iter().map(String::as_str).collect();
            out.push(Protected::Number(
                spelled_number(&group, language).unwrap_or_else(|| group.join(" ")),
            ));
            i = end;
            continue;
        } else if letter(word).is_some() {
            let mut end = i + 1;
            while end < words.len() && near(end - 1, end) && letter(words[end]).is_some() {
                end += 1;
            }
            if words[i..end]
                .iter()
                .any(|word| letter(word).is_some_and(|c| !one_letter_word(c, language)))
                || (i > 0
                    && near(i - 1, i)
                    && (technical_separator(i - 1)
                        || matches!(
                            lower[i - 1].as_str(),
                            "option" | "letter" | "vitamin" | "grade" | "type"
                        )))
                || (end < words.len() && near(end - 1, end) && technical_separator(end))
            {
                out.push(Protected::Letters(words[i..end].concat().to_uppercase()));
            }
            i = end;
            continue;
        } else if known_number(key, language) {
            out.push(Protected::Number(key.to_string()));
        } else if acronym(word) {
            out.push(Protected::Letters(word.to_string()));
        } else if written_identifier(word)
            || (i > 0 && near(i - 1, i) && (joins_identifier(i - 1) || tool(i - 1)))
            || (i + 1 < words.len() && near(i, i + 1) && joins_identifier(i + 1))
        {
            out.push(Protected::Identifier(word.to_string()));
        }
        i += 1;
    }
    out
}

fn normalize_digits(word: &str, language: &str) -> String {
    static GROUPED: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r"^[+-]?\p{Nd}{1,3}(?:[,\u{a0}\u{202f}]\p{Nd}{3})+$")
            .expect("valid grouping pattern")
    });
    if GROUPED.is_match(word) && (!word.contains(',') || matches!(language, "en" | "")) {
        return word
            .chars()
            .filter(|c| !matches!(c, ',' | '\u{a0}' | '\u{202f}'))
            .collect();
    }
    word.to_string()
}

fn known_number(word: &str, language: &str) -> bool {
    if language.is_empty() || word.len() < 3 || word.chars().count() > 48 {
        return false;
    }
    static LEXICON: LazyLock<Vec<NumberLexicon>> = LazyLock::new(|| {
        NUMBER_WORDS
            .iter()
            .map(|(lang, words, endings)| {
                (
                    *lang,
                    number_words(words).into_iter().collect(),
                    number_words(endings),
                )
            })
            .collect()
    });
    let normalized = number_words(word);
    normalized.len() == 1
        && LEXICON.iter().any(|(code, words, endings)| {
            *code == language
                && (words.contains(&normalized[0])
                    || compound_number(&normalized[0], words, endings))
        })
}

pub(super) fn check(input: &str, output: &str, language: &str) -> Result<(), OutputGuardReason> {
    let before = tokens(input, language);
    let after = tokens(output, language);
    if before == after {
        return Ok(());
    }
    let numbers = |token: &&Protected| matches!(token, Protected::Number(_));
    if before
        .iter()
        .filter(numbers)
        .eq(after.iter().filter(numbers))
    {
        Err(OutputGuardReason::ChangedContent)
    } else {
        Err(OutputGuardReason::ChangedNumber)
    }
}
