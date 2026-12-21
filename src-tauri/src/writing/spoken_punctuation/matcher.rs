use std::collections::HashMap;
use std::sync::LazyLock;

use regex::{Regex, RegexBuilder};

use super::marks::{SPACES, SPLIT_WORDS};
use super::tables::LANGUAGES;
use super::types::{Command, Language};

pub(super) struct Matcher {
    pub(super) language: &'static Language,
    pub(super) regex: Regex,
    pub(super) commands: HashMap<String, &'static Command>,
}

/// Lowercase with single spaces; a recognizer comma inside a phrase ("open,
/// quote") is dropped.
pub(super) fn normalize_phrase(phrase: &str) -> String {
    phrase
        .split(|ch: char| ch.is_whitespace() || ch == ',')
        .filter(|word| !word.is_empty())
        .collect::<Vec<_>>()
        .join(" ")
        .to_lowercase()
}

fn build_matcher(language: &'static Language) -> Matcher {
    let mut phrases: Vec<(&'static str, &'static Command)> = language
        .commands
        .iter()
        .flat_map(|command| command.phrases.iter().map(move |phrase| (*phrase, command)))
        .collect();
    // Longest first, so "eckige Klammer auf" wins over "Klammer auf".
    phrases.sort_by_key(|(phrase, _)| std::cmp::Reverse(phrase.chars().count()));
    let pattern = phrases
        .iter()
        .map(|(phrase, _)| {
            phrase
                .split_whitespace()
                .map(regex::escape)
                .collect::<Vec<_>>()
                // Whisper puts commas inside spoken phrases: "open, quote".
                .join(if SPLIT_WORDS.contains(phrase) {
                    r"[ \t]+"
                } else {
                    r"(?:\s*,\s*|\s+)"
                })
        })
        .collect::<Vec<_>>()
        .join("|");
    let regex = RegexBuilder::new(&format!("(?:{pattern})"))
        .case_insensitive(true)
        .build()
        .expect("spoken punctuation pattern is valid");
    let commands = phrases
        .into_iter()
        .map(|(phrase, command)| (normalize_phrase(phrase), command))
        .collect();
    Matcher {
        language,
        regex,
        commands,
    }
}

static MATCHERS: LazyLock<Vec<Matcher>> =
    LazyLock::new(|| LANGUAGES.iter().map(build_matcher).collect());

pub(super) fn matcher_for(transcript_language: Option<&str>) -> Option<&'static Matcher> {
    let base = transcript_language?.split(['-', '_']).next()?.trim();
    MATCHERS
        .iter()
        .find(|matcher| matcher.language.code.eq_ignore_ascii_case(base))
}

impl Matcher {
    pub(super) fn command(&self, matched: &str) -> Option<&'static Command> {
        self.commands.get(&normalize_phrase(matched)).copied()
    }

    /// The command starting exactly at `pos`, if it is a whole word.
    pub(super) fn command_at(&self, text: &str, pos: usize) -> Option<&'static Command> {
        let found = self.regex.find_at(text, pos)?;
        (found.start() == pos && is_whole_word(text, found.start(), found.end()))
            .then(|| self.command(found.as_str()))
            .flatten()
    }
}

pub(super) fn is_word_char(ch: char) -> bool {
    ch.is_alphanumeric() || ch == '_' || ch == '-' || ch == '\'' || ch == '’'
}

/// A command must be a whole word: "Strichpunkte" or "Doppelpunkt-Regel" stay literal.
pub(super) fn is_whole_word(text: &str, start: usize, end: usize) -> bool {
    let left_ok = text[..start]
        .chars()
        .next_back()
        .is_none_or(|ch| !is_word_char(ch));
    let right_ok = text[end..]
        .chars()
        .next()
        .is_none_or(|ch| !is_word_char(ch));
    left_ok && right_ok
}

pub(super) fn skip_spaces(text: &str, pos: usize) -> usize {
    text.len() - text[pos..].trim_start_matches(SPACES).len()
}

/// Skip spaces, then one recognizer-added mark from `marks`, then spaces.
pub(super) fn skip_following_mark(text: &str, pos: usize, marks: &[char]) -> usize {
    let pos = skip_spaces(text, pos);
    match text[pos..].chars().next() {
        Some(ch) if marks.contains(&ch) => skip_spaces(text, pos + ch.len_utf8()),
        _ => pos,
    }
}
