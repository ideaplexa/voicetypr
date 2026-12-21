//! Opt-in spoken punctuation commands.
//!
//! Recognizers write a dictated command such as "semicolon" or "Strichpunkt"
//! as a word. When the user enables this stage, whole-word commands for the
//! transcript language become their symbols before Corrections and Polish run,
//! so it works offline with Polish off.
//!
//! Each command has a trigger. Names that are not ordinary prose always
//! convert. Comma words convert unless they sit between two digits ("3 Komma
//! 5"). Period words ("period", "Punkt", "point") convert only at a phrase end:
//! the end of the dictation, before a recognizer-added `. ? !`, a line break,
//! or another unambiguous command, or between two recognizer commas
//! ("täglich, Punkt, Lisinopril"), where the next word starts a sentence. Words that are mostly prose ("colon",
//! "dos puntos") convert only after the language's prefix ("command colon").
//! A command right after a determiner (article, demonstrative, possessive)
//! stays a word ("a new line of products", "das Komma fehlt"); in German also
//! with one inflected lowercase adjective between them ("der springende
//! Punkt"), since German capitalises nouns ("der Patient Punkt" converts).
//! Words that are often pronouns or verbs ("that", "sein", "dat", "to") are
//! not on the lists. Opening brackets and quotes still convert after a
//! determiner ("bei diesem Klammer auf kurz"). A few fixed phrases ("tres en
//! punto") and a mark that opens a dictation of three or more words ("Comma
//! placement matters") also stay words.
//! The prefix forces any command; the escape word ("literal period") keeps the
//! next command as a word. A comma the recognizer writes next to a converted
//! bracket, quote or joining symbol is a pause, not punctuation, and goes; the
//! comma word keeps one.
//!
//! Command names follow the Dragon, Microsoft and Apple dictation lists for
//! each language; typography follows each language's main reference (Duden,
//! Imprimerie nationale, RAE, ...). Transcript languages carry no region, so
//! regional styles (Swiss German, Québec French) use the main default.

use serde::Serialize;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum SpokenPunctuationTrigger {
    Always,
    /// Comma words: stay literal between two digits ("3 Komma 5").
    NotBetweenDigits,
    /// Period words: only at a phrase end.
    PhraseEnd,
    /// Mostly-prose words: only right after the language's prefix.
    PrefixOnly,
}

/// One command as shown in Settings.
#[derive(Debug, Clone, Serialize)]
pub struct SpokenPunctuationCommand {
    pub phrases: Vec<&'static str>,
    pub symbol: &'static str,
    pub trigger: SpokenPunctuationTrigger,
}

/// One language's commands as shown in Settings.
#[derive(Debug, Clone, Serialize)]
pub struct SpokenPunctuationLanguage {
    pub code: &'static str,
    pub prefix: &'static str,
    pub escape: &'static str,
    pub commands: Vec<SpokenPunctuationCommand>,
}

mod apply;
mod dutch;
mod english;
mod french;
mod german;
mod italian;
mod marks;
mod matcher;
mod polish;
mod portuguese;
mod reference;
mod render;
mod rules;
mod spanish;
mod tables;
mod types;

pub(crate) use apply::apply_spoken_punctuation;
pub(super) use apply::{break_for_phrase, escape_word};
pub use reference::spoken_punctuation_reference;

#[cfg(test)]
#[path = "spoken_punctuation_tests.rs"]
mod tests;
