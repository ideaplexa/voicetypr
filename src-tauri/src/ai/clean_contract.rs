use super::{clauses, Mark};
use regex::Regex;
use std::sync::LazyLock;
use unicode_normalization::UnicodeNormalization;

#[path = "clean_projection.rs"]
mod projection;
pub(super) use projection::project;
pub(crate) use projection::Projection;

struct SpeechRules {
    language: &'static str,
    fillers: &'static [&'static str],
    restart_words: &'static [&'static str],
    small_numbers: &'static [&'static str],
}

const RULES: &[SpeechRules] = &[
    SpeechRules {
        language: "en",
        fillers: &["um", "umm", "uh", "uhh", "erm"],
        restart_words: &["please", "check", "send", "open", "start"],
        small_numbers: &[
            "zero", "one", "two", "three", "four", "five", "six", "seven", "eight", "nine",
        ],
    },
    SpeechRules {
        language: "de",
        fillers: &["äh", "ähm", "öhm"],
        restart_words: &[],
        small_numbers: &[
            "null", "eins", "zwei", "drei", "vier", "fünf", "sechs", "sieben", "acht", "neun",
        ],
    },
    SpeechRules {
        language: "es",
        fillers: &["ehm", "esteee"],
        restart_words: &[],
        small_numbers: &[
            "cero", "uno", "dos", "tres", "cuatro", "cinco", "seis", "siete", "ocho", "nueve",
        ],
    },
    SpeechRules {
        language: "fr",
        fillers: &["euh", "euuh"],
        restart_words: &[],
        small_numbers: &[
            "zéro", "un", "deux", "trois", "quatre", "cinq", "six", "sept", "huit", "neuf",
        ],
    },
    SpeechRules {
        language: "it",
        fillers: &["ehm", "uhm"],
        restart_words: &[],
        small_numbers: &[
            "zero", "uno", "due", "tre", "quattro", "cinque", "sei", "sette", "otto", "nove",
        ],
    },
    SpeechRules {
        language: "nl",
        fillers: &["ehm", "uhm"],
        restart_words: &[],
        small_numbers: &[
            "nul", "één", "twee", "drie", "vier", "vijf", "zes", "zeven", "acht", "negen",
        ],
    },
    SpeechRules {
        language: "pl",
        fillers: &["yyy", "eee"],
        restart_words: &[],
        small_numbers: &[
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
    },
    SpeechRules {
        language: "pt",
        fillers: &["ahn", "ãhn"],
        restart_words: &[],
        small_numbers: &[
            "zero", "um", "dois", "três", "quatro", "cinco", "seis", "sete", "oito", "nove",
        ],
    },
];

const UNKNOWN: SpeechRules = SpeechRules {
    language: "",
    fillers: &[],
    restart_words: &[],
    small_numbers: &[],
};

#[derive(Clone, Copy, PartialEq, Eq)]
enum TokenKind {
    Word,
    Number,
    Literal,
}

struct Token {
    value: String,
    kind: TokenKind,
    start: usize,
    end: usize,
}

fn tokenized(text: &str, rules: &SpeechRules) -> Vec<Token> {
    static TOKEN: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(
            r"(?x)
        (?P<literal>
            [[:alpha:]][[:alnum:]+.-]*://[^\s<>\x22]+ |
            [\p{L}\p{Nd}_.+%!-]+@[\p{L}\p{Nd}.-]+ |
            (?:[\p{L}]:[\\/]|\.{1,2}[\\/]|[~/\\])[\p{L}\p{Nd}_.+%~:/\\-]+ |
            (?:^|\s)--?[\p{L}_][\p{L}\p{Nd}_-]* |
            [\p{L}][\p{L}\p{Nd}]*(?:[._/\\][\p{L}\p{Nd}]+)+ |
            [\p{L}]+-\p{Nd}+[\p{L}\p{Nd}-]* |
            != | ![\p{L}_][\p{L}\p{Nd}_]* |
            -- | [@&+/\\_=<>*|%°‰′″'\x22‘’‚‹›“”„«»「」?¿] | \p{Sc} | \p{Sm} | \p{No} | \p{So}
        ) |
        (?P<number>[+−–—-]?(?:[.,]\p{Nd}+|\p{Nd}+(?:[.,:/−–—-]\p{Nd}+|[\x{a0}\x{202f}]\p{Nd}{3}\b)*)(?:\b|$)) |
        (?P<word>[\p{L}\p{M}\p{Nd}]+(?:['’][\p{L}\p{M}\p{Nd}]+)*)
    ",
        )
        .expect("valid Clean Dictation token pattern")
    });
    static GROUPED: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r"^[+-]?[0-9]{1,3}(?:[,\x{a0}\x{202f}][0-9]{3})+$")
            .expect("valid thousands grouping")
    });
    TOKEN
        .captures_iter(text)
        .map(|capture| {
            let m = capture.get(0).expect("whole token");
            let raw = m.as_str();
            let (kind, value) = if capture.name("number").is_some() {
                let grouped =
                    GROUPED.is_match(raw) && (!raw.contains(',') || rules.language == "en");
                (
                    TokenKind::Number,
                    if grouped {
                        raw.chars()
                            .filter(|c| !matches!(c, ',' | '\u{a0}' | '\u{202f}'))
                            .collect()
                    } else {
                        raw.to_owned()
                    },
                )
            } else if capture.name("literal").is_some() {
                (
                    TokenKind::Literal,
                    if raw.chars().count() == 1 {
                        raw.to_owned()
                    } else {
                        raw.trim()
                            .trim_end_matches(['.', ',', '!', ';', ')', ']'])
                            .to_owned()
                    },
                )
            } else if written_identifier(text, raw, m.start(), m.end()) {
                (TokenKind::Literal, raw.to_owned())
            } else {
                (
                    TokenKind::Word,
                    raw.nfc()
                        .collect::<String>()
                        .to_lowercase()
                        .replace('’', "'"),
                )
            };
            Token {
                value,
                kind,
                start: m.start(),
                end: m.end(),
            }
        })
        .collect()
}

fn written_identifier(text: &str, word: &str, start: usize, end: usize) -> bool {
    word.chars().skip(1).any(char::is_uppercase)
        && (word.chars().any(char::is_lowercase) || word.chars().count() >= 2)
        || word.chars().any(char::is_alphabetic) && word.chars().any(char::is_numeric)
        || text[..start].ends_with('=')
        || text[end..].starts_with('=')
}

fn written_ordinal_marker(raw: &str, token: &Token) -> Option<usize> {
    let before = &raw[..token.start];
    let line = before.rsplit_once('\n').map_or(before, |(_, tail)| tail);
    (token.kind == TokenKind::Number
        && line.trim().is_empty()
        && raw[token.end..].starts_with(['.', ')'])
        && raw[token.end + 1..].starts_with(char::is_whitespace))
    .then(|| token.value.parse().ok())
    .flatten()
}

fn formatting_tokens(text: &str, tokens: &[Token], skip_list_markers: bool) -> Vec<usize> {
    if !skip_list_markers {
        return Vec::new();
    }
    let starts: Vec<_> = tokens
        .iter()
        .enumerate()
        .filter_map(|(i, token)| written_ordinal_marker(text, token).map(|number| (i, number)))
        .collect();
    if starts.len() < 2 || !starts.iter().enumerate().all(|(i, (_, n))| *n == i + 1) {
        return Vec::new();
    }
    starts.into_iter().map(|(i, _)| i).collect()
}

fn equivalent(a: &Token, b: &Token, rules: &SpeechRules) -> bool {
    if a.kind == b.kind && a.value == b.value {
        return true;
    }
    if a.kind != TokenKind::Word
        || b.kind != TokenKind::Number
        || b.value.len() != 1
        || matches!(
            (rules.language, a.value.as_str()),
            ("de" | "nl", "acht") | ("fr", "neuf") | ("it", "sei")
        )
    {
        return false;
    }
    rules
        .small_numbers
        .iter()
        .position(|word| *word == a.value)
        .is_some_and(|value| value != 1 && b.value.as_bytes()[0] == b'0' + value as u8)
}

fn is_disfluency(input: &str, raw: &[Token], i: usize, rules: &SpeechRules) -> bool {
    let Some(next) = raw.get(i + 1) else {
        return false;
    };
    raw[i].kind == TokenKind::Word
        && next.kind == TokenKind::Word
        && raw[i].value == next.value
        && (i == 0 || input[raw[i - 1].end..raw[i].start].contains(['.', '!', '?', '\n']))
        && rules.restart_words.contains(&raw[i].value.as_str())
        && matches!(input[raw[i].end..next.start].trim(), "—" | "–")
}

fn marks_at_tokens(text: &str, tokens: &[Token]) -> Vec<Mark> {
    let mut marks = vec![Mark::None; tokens.len()];
    let mut cut = 0;
    let mut token = 0;
    for (clause, mark) in clauses(text) {
        cut += clause.len();
        if cut == text.len() {
            break;
        }
        while tokens.get(token).is_some_and(|next| next.start < cut) {
            token += 1;
        }
        if let Some(i) = token.checked_sub(1) {
            if tokens[i].end <= cut && (mark == Mark::End || marks[i] == Mark::None) {
                marks[i] = mark;
            }
        }
    }
    marks
}

pub(super) fn preserves_words(input: &str, output: &str, language: &str) -> bool {
    let rules = RULES
        .iter()
        .find(|r| r.language == language)
        .unwrap_or(&UNKNOWN);
    let raw = tokenized(input, rules);
    let written = tokenized(output, rules);
    if written.is_empty() {
        return false;
    }
    let raw_has_markers = raw
        .iter()
        .any(|token| written_ordinal_marker(input, token).is_some());
    let added_markers = formatting_tokens(output, &written, !raw_has_markers);
    let raw_marks = marks_at_tokens(input, &raw);
    let written_marks = marks_at_tokens(output, &written);
    let mut added_markers = added_markers.into_iter().peekable();
    let mut j = 0;
    let mut matched_restart = false;
    for (i, token) in raw.iter().enumerate() {
        if added_markers.peek() == Some(&j) {
            added_markers.next();
            j += 1;
        }
        if written
            .get(j)
            .is_some_and(|other| equivalent(token, other, rules))
        {
            let mark = written_marks[j];
            if let Some(next) = written.get(j + 1) {
                if mark == Mark::End && raw_marks[i] != mark {
                    return false;
                }
                if matches!(
                    token.value.to_lowercase().as_str(),
                    "no" | "nein" | "non" | "não" | "nie" | "nee"
                ) && raw.get(i + 1).is_some_and(|after| {
                    let punctuation =
                        |c: &char| matches!(c, ',' | ':' | ';' | '(' | '-' | '‑' | '–' | '—');
                    !output[written[j].end..next.start]
                        .chars()
                        .filter(punctuation)
                        .eq(input[token.end..after.start].chars().filter(punctuation))
                }) {
                    return false;
                }
            }
            j += 1;
            matched_restart = is_disfluency(input, &raw, i, rules);
        } else if matched_restart {
            matched_restart = false;
        } else if token.kind != TokenKind::Word
            || !rules.fillers.contains(&token.value.as_str())
            || input[token.end..].starts_with(['-', '‑', '–', '—'])
            || input[..token.start].ends_with(['-', '‑', '–', '—'])
        {
            return false;
        }
    }
    j == written.len()
}

#[cfg(test)]
#[path = "clean_contract_tests.rs"]
mod tests;
