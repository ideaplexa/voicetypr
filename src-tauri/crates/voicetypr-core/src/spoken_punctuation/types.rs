use super::SpokenPunctuationTrigger as Trigger;

/// How a symbol joins the surrounding words.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Placement {
    /// `, ; : ? ! . …` attach to the previous word, replacing a mark the
    /// recognizer put next to the command; one space follows.
    AfterWord,
    /// `% *` attach to the previous word; a recognizer comma before goes.
    Suffix,
    /// Line or paragraph break; the next word starts the new line.
    Break,
    /// `( [ { „ “ « ¿ ¡ # §` attach to the next word. A recognizer comma
    /// before goes, except before `¿ ¡` where Spanish needs one.
    Opening,
    /// `) ] } “ ” »` attach to the previous word. A recognizer comma on either
    /// side goes; a sentence end after stays.
    Closing,
    /// `– — & + - =` stand alone with one space on each side.
    Spaced,
    /// `- / \ — –` join the neighbouring words without spaces; recognizer
    /// commas on either side go.
    Joining,
}

pub(super) struct Command {
    pub(super) phrases: &'static [&'static str],
    pub(super) symbol: &'static str,
    pub(super) placement: Placement,
    pub(super) trigger: Trigger,
}

pub(super) const fn always(
    phrases: &'static [&'static str],
    symbol: &'static str,
    placement: Placement,
) -> Command {
    Command {
        phrases,
        symbol,
        placement,
        trigger: Trigger::Always,
    }
}

pub(super) const fn comma(phrases: &'static [&'static str]) -> Command {
    Command {
        phrases,
        symbol: ",",
        placement: Placement::AfterWord,
        trigger: Trigger::NotBetweenDigits,
    }
}

pub(super) const fn phrase_end(phrases: &'static [&'static str]) -> Command {
    Command {
        phrases,
        symbol: ".",
        placement: Placement::AfterWord,
        trigger: Trigger::PhraseEnd,
    }
}

pub(super) const fn prefixed(
    phrases: &'static [&'static str],
    symbol: &'static str,
    placement: Placement,
) -> Command {
    Command {
        phrases,
        symbol,
        placement,
        trigger: Trigger::PrefixOnly,
    }
}

pub(super) struct Language {
    pub(super) code: &'static str,
    /// Forces the next command, e.g. "command comma".
    pub(super) prefix: &'static str,
    /// Keeps the next command as words, e.g. "literal period".
    pub(super) escape: &'static str,
    /// Articles, demonstratives and possessives: a command right after one is
    /// talked about, not dictated.
    pub(super) articles: &'static [&'static str],
    /// Fixed phrases that end in a command name and mean something else
    /// ("en punto" is "on the dot").
    pub(super) fixed_phrases: &'static [&'static str],
    pub(super) commands: &'static [Command],
}
