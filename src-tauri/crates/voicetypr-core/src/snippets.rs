//! Whole-utterance matching only. Canonical equivalence is for comparison, never
//! a rewrite of transcript or literal body bytes.
use unicode_normalization::UnicodeNormalization;

use serde::{Deserialize, Serialize};

use crate::languages::{language_scope_matches, supported_language_base};

fn default_true() -> bool {
    true
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct Snippet {
    pub trigger: String,
    pub body: String,
    #[serde(default)]
    pub language: Option<String>,
    #[serde(default = "default_true")]
    pub enabled: bool,
    #[serde(default = "default_true")]
    pub preserve_literal: bool,
}

/// The form two spellings are compared in; never used to rewrite text.
pub fn comparison_text(text: &str, turkic: bool) -> String {
    text.nfc()
        .map(|ch| match (turkic, ch) {
            (true, 'I') => 'ı',
            (true, 'İ') => 'i',
            _ => ch,
        })
        .collect()
}

fn is_terminator(ch: char, language: Option<&str>) -> bool {
    matches!(ch, '.' | '!' | '?')
        || matches!(
            (language, ch),
            (Some("bn" | "hi"), '।' | '॥') | (Some("ur"), '۔' | '؟')
        )
        || (matches!(language, Some("ja" | "zh")) && matches!(ch, '。' | '！' | '？'))
}

/// Unicode simple case folding (1-to-1 scalar mapping, matching `CaseFolding.txt`
/// status C + S). Preserves scalar count so `Straße` stays distinct from `Strasse`
/// and non-Turkic `İ` stays distinct from `i`, while folding `ẞ -> ß`, `ς -> σ`,
/// `ſ -> s`, `µ -> μ`, etc.
fn simple_case_fold(ch: char) -> char {
    if ch.is_ascii() {
        return ch.to_ascii_lowercase();
    }
    match ch {
        '\u{00B5}' => '\u{03BC}', // MICRO SIGN -> GREEK SMALL LETTER MU
        '\u{017F}' => 's',        // LATIN SMALL LETTER LONG S -> s
        '\u{0345}' => '\u{03B9}', // COMBINING GREEK YPOGEGRAMMENI -> iota
        '\u{03C2}' => '\u{03C3}', // GREEK SMALL LETTER FINAL SIGMA -> sigma
        '\u{03D0}' => '\u{03B2}', // GREEK BETA SYMBOL -> beta
        '\u{03D1}' => '\u{03B8}', // GREEK THETA SYMBOL -> theta
        '\u{03D5}' => '\u{03C6}', // GREEK PHI SYMBOL -> phi
        '\u{03D6}' => '\u{03C0}', // GREEK PI SYMBOL -> pi
        '\u{03F0}' => '\u{03BA}', // GREEK KAPPA SYMBOL -> kappa
        '\u{03F1}' => '\u{03C1}', // GREEK RHO SYMBOL -> rho
        '\u{03F5}' => '\u{03B5}', // GREEK LUNATE EPSILON SYMBOL -> epsilon
        '\u{1E9B}' => '\u{1E61}', // LATIN SMALL LETTER LONG S WITH DOT ABOVE -> ṡ
        '\u{1E9E}' => '\u{00DF}', // LATIN CAPITAL LETTER SHARP S -> ß
        '\u{1FBE}' => '\u{03B9}', // GREEK PROSGEGRAMMENI -> iota
        '\u{1C80}' => '\u{0432}', // CYRILLIC SMALL LETTER ROUNDED VE -> в
        '\u{1C81}' => '\u{0434}', // CYRILLIC SMALL LETTER LONG-LEGGED DE -> д
        '\u{1C82}' => '\u{043E}', // CYRILLIC SMALL LETTER NARROW O -> о
        '\u{1C83}' => '\u{0441}', // CYRILLIC SMALL LETTER WIDE ES -> с
        '\u{1C84}' | '\u{1C85}' => '\u{0442}', // CYRILLIC TALL/THREE-LEGGED TE -> т
        '\u{1C86}' => '\u{044A}', // CYRILLIC SMALL LETTER TALL HARD SIGN -> ъ
        '\u{1C87}' => '\u{0463}', // CYRILLIC SMALL LETTER TALL YAT -> ѣ
        '\u{1C88}' => '\u{A64B}', // CYRILLIC SMALL LETTER UNBLENDED UK -> ꙋ
        '\u{13A0}'..='\u{13F5}' => ch,
        '\u{13F8}'..='\u{13FD}' => char::from_u32(ch as u32 - 8).unwrap_or(ch),
        '\u{AB70}'..='\u{ABBF}' => char::from_u32(ch as u32 - (0xAB70 - 0x13A0)).unwrap_or(ch),
        _ => {
            // Simple case folding never expands one scalar into multiple scalars
            // (e.g., U+0130 'İ' expands to 'i' + U+0307 under full lowercase, so it
            // must stay unexpanded here).
            let mut lower = ch.to_lowercase();
            match (lower.next(), lower.next()) {
                (Some(single), None) => single,
                _ => ch,
            }
        }
    }
}

/// Whole-string equality under Unicode simple case folding without compiling a regex.
fn eq_simple_case_fold(left: &str, right: &str) -> bool {
    if left.is_ascii() && right.is_ascii() {
        return left.eq_ignore_ascii_case(right);
    }
    let mut left_chars = left.chars();
    let mut right_chars = right.chars();
    loop {
        match (left_chars.next(), right_chars.next()) {
            (Some(a), Some(b)) => {
                if a != b && simple_case_fold(a) != simple_case_fold(b) {
                    return false;
                }
            }
            (None, None) => return true,
            _ => return false,
        }
    }
}

pub fn match_snippet<'a>(
    text: &str,
    snippets: &'a [Snippet],
    transcript_language: Option<&str>,
) -> Option<&'a Snippet> {
    if snippets.is_empty() {
        return None;
    }
    let language = transcript_language.and_then(supported_language_base);
    let turkic = matches!(language.as_deref(), Some("tr" | "az"));
    let trimmed = comparison_text(text.trim(), turkic);
    let text_chars = trimmed.chars().count();
    let eligible: Vec<_> = snippets
        .iter()
        .filter(|snippet| {
            snippet.enabled
                && language_scope_matches(snippet.language.as_deref(), transcript_language)
        })
        .map(|snippet| (snippet, comparison_text(&snippet.trigger, turkic)))
        // Simple folding preserves scalar count. Skip triggers that cannot
        // possibly be a whole-utterance match.
        .filter(|(_, trigger)| {
            let chars = trigger.chars().count();
            chars == text_chars || chars + 1 == text_chars
        })
        .collect();
    if eligible.is_empty() {
        return None;
    }

    // Unicode simple case folding keeps Straße distinct from Strasse.
    // Do not use compatibility normalization, accent stripping or full folding:
    // those would make unrelated trigger spellings equivalent.
    if let Some((snippet, _)) = eligible
        .iter()
        .filter(|(_, trigger)| eq_simple_case_fold(&trimmed, trigger))
        .max_by_key(|(snippet, _)| snippet.trigger.len())
    {
        return Some(snippet);
    }

    // Tolerate exactly one provider-added terminator. Never strip a leading ¿,
    // internal punctuation, repeated endings or punctuation in a stored trigger.
    let last = trimmed.chars().last()?;
    if !is_terminator(last, language.as_deref()) {
        return None;
    }
    let without_terminator = &trimmed[..trimmed.len() - last.len_utf8()];
    eligible
        .into_iter()
        .filter(|(_, trigger)| {
            !trigger
                .chars()
                .last()
                .is_some_and(|ch| is_terminator(ch, language.as_deref()))
                && eq_simple_case_fold(without_terminator, trigger)
        })
        .max_by_key(|(snippet, _)| snippet.trigger.len())
        .map(|(snippet, _)| snippet)
}

#[cfg(test)]
#[path = "snippet_tests.rs"]
mod tests;
