//! Canonical spoken inline-edit phrases. `COMMAND_REGEX` is built from these
//! lists, so the editor and every other consumer see the same set.

/// What applying an inline-edit phrase does to the text around it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum InlineEditPhraseKind {
    /// Takes back words that were already dictated.
    Deleting,
    /// Forward formatting: nothing already dictated changes.
    LineBreak,
}

/// Lowercase, single-space separated; matched in this order.
const DELETING: &[&str] = &[
    "scratch the last sentence",
    "scratch that",
    "delete the last sentence",
    "delete last sentence",
    "remove the last sentence",
    "remove last sentence",
    "delete the last word",
    "delete last word",
    "delete that word",
];

const LINE_BREAK: &[&str] = &["new paragraph", "new line"];

impl InlineEditPhraseKind {
    pub const fn all() -> [Self; 2] {
        [Self::Deleting, Self::LineBreak]
    }

    pub const fn phrases(self) -> &'static [&'static str] {
        match self {
            Self::Deleting => DELETING,
            Self::LineBreak => LINE_BREAK,
        }
    }

    /// Whether lowercase word tokens contain any phrase of this kind.
    pub fn found_in(self, words: &[&str]) -> bool {
        self.phrases()
            .iter()
            .any(|phrase| words_contain_phrase(words, phrase))
    }
}

/// Whether `words` contains `phrase` as consecutive whole tokens.
pub fn words_contain_phrase(words: &[&str], phrase: &str) -> bool {
    let length = phrase.split_whitespace().count();
    length > 0
        && words
            .windows(length)
            .any(|window| window.iter().copied().eq(phrase.split_whitespace()))
}

pub(super) fn command_alternation() -> String {
    InlineEditPhraseKind::all()
        .iter()
        .flat_map(|kind| kind.phrases())
        .map(|phrase| phrase.replace(' ', r"[ \t]+"))
        .collect::<Vec<_>>()
        .join("|")
}

#[cfg(test)]
mod tests {
    use super::super::{classify_command, COMMAND_REGEX};
    use super::*;

    #[test]
    fn canonical_phrases_and_command_regex_cannot_drift() {
        let (_, group) = COMMAND_REGEX
            .as_str()
            .split_once("(?P<cmd>")
            .expect("cmd group");
        let alternatives: Vec<_> = group
            .strip_suffix(')')
            .expect("cmd group closes the pattern")
            .split('|')
            .map(|alternative| alternative.replace(r"[ \t]+", " "))
            .collect();
        let canonical: Vec<_> = InlineEditPhraseKind::all()
            .iter()
            .flat_map(|kind| kind.phrases())
            .copied()
            .collect();
        assert_eq!(alternatives, canonical);

        for kind in InlineEditPhraseKind::all() {
            for phrase in kind.phrases() {
                let captures = COMMAND_REGEX.captures(phrase).expect(phrase);
                assert_eq!(&captures["cmd"], *phrase);
                let command = classify_command(phrase).expect(phrase);
                assert_eq!(
                    command.is_line_break(),
                    kind == InlineEditPhraseKind::LineBreak,
                    "{phrase}"
                );
            }
        }
        assert_eq!(InlineEditPhraseKind::Deleting.phrases().len(), 9);
        assert_eq!(InlineEditPhraseKind::LineBreak.phrases().len(), 2);
    }

    #[test]
    fn matches_whole_consecutive_tokens_by_kind() {
        let words = ["our", "new", "line", "of", "scratch", "thatch"];
        assert!(InlineEditPhraseKind::LineBreak.found_in(&words));
        assert!(!InlineEditPhraseKind::Deleting.found_in(&words));
    }
}
