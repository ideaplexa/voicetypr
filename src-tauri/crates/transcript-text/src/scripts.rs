//! Script selection is explicit. Never infer the language of a mixed take.
use regex::Regex;
use std::{ops::Range, sync::LazyLock};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum IndicLanguage {
    Bn,
    Hi,
    Ur,
}

impl IndicLanguage {
    pub fn from_language_code(code: &str) -> Option<Self> {
        match code
            .trim()
            .split(['-', '_'])
            .next()?
            .to_ascii_lowercase()
            .as_str()
        {
            "bn" => Some(Self::Bn),
            "hi" => Some(Self::Hi),
            "ur" => Some(Self::Ur),
            _ => None,
        }
    }

    pub fn contains(self, c: char) -> bool {
        match self {
            Self::Bn => matches!(c, '\u{0980}'..='\u{09ff}'),
            Self::Hi => matches!(c, '\u{0900}'..='\u{097f}'),
            Self::Ur => {
                matches!(c,'\u{0600}'..='\u{06ff}'|'\u{0750}'..='\u{077f}'|'\u{0870}'..='\u{08ff}'|'\u{fb50}'..='\u{fdff}'|'\u{fe70}'..='\u{feff}')
            }
        }
    }

    pub fn stop(self) -> char {
        if self == Self::Ur {
            '۔'
        } else {
            '।'
        }
    }
    pub fn zero(self) -> char {
        match self {
            Self::Bn => '০',
            Self::Hi => '०',
            Self::Ur => '۰',
        }
    }
}

pub fn digit(c: char) -> Option<u32> {
    let zero = match c {
        '0'..='9' => '0',
        '০'..='৯' => '০',
        '०'..='९' => '०',
        '۰'..='۹' => '۰',
        _ => return None,
    };
    Some(c as u32 - zero as u32)
}

/// Comparison only. A full-width stop is an unconditional boundary in clauses(),
/// including when the next sentence has no leading whitespace.
pub fn fold(text: &str) -> String {
    text.chars()
        .map(|c| match c {
            '।' | '॥' | '۔' => '。',
            '؟' => '?',
            '٫' => '.',
            _ => digit(c).map_or(c, |d| (b'0' + d as u8) as char),
        })
        .collect()
}

// Mask inline literals before testing the line for structure: an equals sign
// inside backticks must not lock unrelated prose on that line.
static CODE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(?s)```.*?(?:```|\z)|`[^`\n]*(?:`|\n|\z)").unwrap());
static TECH: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(
        r#"(?ix)
    (?:[a-z][a-z0-9+.-]*://|www\.|[\w.+-]+@|[~.]?[/\\]|[a-z]:\\|[@\x23])[^\s`"<>।॥۔؟]+
    | (?:[0-9a-f]{1,4}:){3,7}[0-9a-f]{1,4}
    | (?:[0-9a-f]{0,4}:){1,6}:[0-9a-f]{0,4}(?::[0-9a-f]{1,4})*
    | [\w-]+(?:[/\\][\w.-]+)+
    | [\w-]*_[\w.-]+
    | [\p{Latin}\d-]+(?:\.[\p{Latin}\d-]+){2,}
    | [\p{Latin}\d-]*\p{Latin}[\p{Latin}\d-]*\.[\p{Latin}\d-]+
    | \d+\.\p{Latin}[\p{Latin}\d-]*
    | [\p{Latin}-]*\p{Latin}[\p{Latin}-]*\d+[\p{Latin}\d-]*
    | \d+-?\p{Latin}[\p{Latin}\d-]*
    | \d{8,}
"#,
    )
    .unwrap()
});

pub fn protected_ranges(text: &str, terms: &[String]) -> Vec<Range<usize>> {
    let mut ranges: Vec<_> = CODE.find_iter(text).map(|m| m.range()).collect();
    let mut masked = text.as_bytes().to_vec();
    for range in &ranges {
        for byte in &mut masked[range.clone()] {
            if *byte != b'\n' {
                *byte = b' ';
            }
        }
    }
    let masked = std::str::from_utf8(&masked).expect("whole code spans masked");
    let mut offset = 0;
    for line in masked.split_inclusive('\n') {
        let body = line.trim_end_matches(['\r', '\n']);
        if crate::line_has_structural_guard(body) {
            ranges.push(offset..offset + body.len());
        } else if let Some((marker, tail)) = body.trim_start().split_once('.') {
            if !marker.is_empty()
                && marker.chars().all(|c| digit(c).is_some())
                && tail.starts_with(char::is_whitespace)
            {
                let start = offset + body.len() - body.trim_start().len();
                ranges.push(start..start + marker.len() + 1);
            }
        }
        offset += line.len();
    }
    for m in TECH.find_iter(masked) {
        let token = m
            .as_str()
            .trim_end_matches(['.', ',', ';', ':', '!', '?', ')', ']', '”', '’', '\'']);
        if token.contains('/')
            && !token.starts_with('/')
            && token.chars().all(|c| c == '/' || digit(c).is_some())
        {
            continue;
        }
        ranges.push(m.start()..m.start() + token.len());
    }
    for term in terms.iter().filter(|s| !s.is_empty()) {
        for (start, _) in text.match_indices(term) {
            let end = start + term.len();
            if !text[..start].ends_with(char::is_alphanumeric)
                && !text[end..].starts_with(char::is_alphanumeric)
            {
                ranges.push(start..end);
            }
        }
    }
    ranges.sort_unstable_by_key(|r| r.start);
    let mut merged: Vec<Range<usize>> = Vec::new();
    for span in ranges {
        if let Some(last) = merged.last_mut().filter(|r| r.end > span.start) {
            last.end = last.end.max(span.end);
        } else if !span.is_empty() {
            merged.push(span);
        }
    }
    merged
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Target {
    Native,
    Romanized,
}

#[derive(Debug, Clone)]
pub struct IndicPolishIntent {
    pub language: IndicLanguage,
    pub target: Option<Target>,
    pub keep_latin: bool,
    pub terms: Vec<String>,
}
