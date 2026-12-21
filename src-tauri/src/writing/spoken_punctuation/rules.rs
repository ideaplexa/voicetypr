use super::marks::{ENGINE_MARKS, OPENING_SYMBOLS, SPACES};
use super::matcher::{is_word_char, normalize_phrase, skip_following_mark, skip_spaces, Matcher};
use super::types::{Command, Language, Placement};
use super::SpokenPunctuationTrigger as Trigger;

/// What the word directly before a command says about it.
pub(super) enum Preceding {
    /// The prefix word starting at this byte offset: convert.
    Prefix(usize),
    /// The escape word starting at this byte offset: keep the command as words.
    Escape(usize),
    /// An article: the command is talked about, not dictated.
    Article,
    Other,
}

/// Classify the word right before a command. One recognizer-added mark
/// between a prefix or escape and the command is tolerated ("command, comma").
pub(super) fn preceding_word(
    before: &str,
    matched: &Command,
    phrase: &str,
    language: &Language,
) -> Preceding {
    let adjacent = before.trim_end_matches(SPACES);
    let after_mark = adjacent
        .strip_suffix(ENGINE_MARKS)
        .map(|rest| rest.trim_end_matches(SPACES));
    let last_word = |text: &str| {
        text.char_indices()
            .rev()
            .take_while(|(_, ch)| is_word_char(*ch))
            .last()
            .map(|(start, _)| (start, text[start..].to_lowercase()))
    };
    let is_word = |word: &str, candidate: &str| word == candidate.to_lowercase();
    for text in [Some(adjacent), after_mark].into_iter().flatten() {
        if let Some((start, word)) = last_word(text) {
            if is_word(&word, language.prefix) {
                return Preceding::Prefix(start);
            }
            if is_word(&word, language.escape) {
                return Preceding::Escape(start);
            }
        }
    }
    let is_article = |word: &str| {
        language
            .articles
            .iter()
            .any(|article| is_word(word, article))
    };
    let Some((start, word)) = last_word(adjacent) else {
        return Preceding::Other;
    };
    if language
        .fixed_phrases
        .contains(&format!("{word} {}", normalize_phrase(phrase)).as_str())
    {
        return Preceding::Article;
    }
    if opens_quote_or_bracket(matched) {
        return Preceding::Other;
    }
    let earlier = adjacent[..start].trim_end_matches(SPACES);
    let adjective = language.code == "de"
        && earlier.len() < start
        && adjacent[start..].starts_with(char::is_lowercase)
        && ["e", "en", "er", "es", "em"]
            .iter()
            .any(|ending| word.ends_with(ending))
        && last_word(earlier).is_some_and(|(_, word)| is_article(&word));
    if is_article(&word) || adjective {
        Preceding::Article
    } else {
        Preceding::Other
    }
}

fn opens_quote_or_bracket(command: &Command) -> bool {
    command.placement == Placement::Opening
        && command
            .symbol
            .starts_with(['(', '[', '{', '„', '“', '«', '‘', '‚'])
}

/// A mark that attaches to a previous word, opening a dictation of three or
/// more words, is its name: "Comma placement matters". Closing marks are
/// left alone: they may close a quote from the previous take.
pub(super) fn opens_dictation(command: &Command, text: &str, start: usize, end: usize) -> bool {
    command.placement == Placement::AfterWord
        && text[..start].trim().is_empty()
        && text[end..]
            .split_whitespace()
            .filter(|word| word.chars().any(char::is_alphanumeric))
            .count()
            >= 2
}

/// End of the dictation (a recognizer comma may trail: "Punkt,"), a
/// recognizer's sentence end or line break, or an unambiguous command. A
/// speculative period word never qualifies another.
pub(super) fn at_phrase_end(matcher: &Matcher, text: &str, end: usize) -> bool {
    let pos = skip_spaces(text, end);
    match text[pos..].chars().next() {
        None | Some('.' | '?' | '!' | '…' | '\n') => true,
        Some(_) => {
            if skip_following_mark(text, pos, &[',']) == text.len() {
                return true;
            }
            let pos = skip_following_mark(text, pos, &[',']);
            matcher.command_at(text, pos).is_some_and(|next| {
                matches!(next.trigger, Trigger::Always | Trigger::NotBetweenDigits)
            })
        }
    }
}

/// Whisper writes the pauses around a dictated period word as commas
/// ("zweimal täglich, Punkt, Lisinopril"). The comma before must still be in
/// the uncopied transcript (`before`), not one a previous command consumed.
/// Parakeet writes only the comma after ("Fettgewebe Punkt, kein"); in German,
/// where that is measured on med-dictate, a word right before it is enough,
/// unless that word is a preposition ("von Punkt zu Punkt, bis"). "The trial
/// period, which ends today" shows why not elsewhere.
pub(super) fn set_off_by_commas(before: &str, text: &str, end: usize, language: &Language) -> bool {
    const GERMAN_PREPOSITIONS: &[&str] = &[
        "zu", "von", "um", "auf", "in", "an", "bis", "nach", "ab", "mit", "bei", "über", "unter",
        "vor", "hinter", "durch", "für", "gegen", "ohne", "zum", "zur", "am", "im", "vom", "beim",
    ];
    let before = before.trim_end_matches(SPACES);
    let comma_after = text[skip_spaces(text, end)..].starts_with(',');
    let previous = before
        .rsplit(|ch: char| !is_word_char(ch))
        .next()
        .unwrap_or_default()
        .to_lowercase();
    (before.ends_with(',') && comma_after)
        || (language.code == "de"
            && comma_after
            && !previous.is_empty()
            && !GERMAN_PREPOSITIONS.contains(&previous.as_str()))
}

/// Capitalise the word that starts at `at`, after spaces and opening symbols,
/// while the period written before it is still there.
pub(super) fn capitalize_at(out: &mut String, at: usize) {
    if !out
        .get(..at)
        .is_some_and(|written| written.trim_end_matches(SPACES).ends_with('.'))
    {
        return;
    }
    let Some((offset, ch)) = out[at..]
        .char_indices()
        .find(|(_, ch)| !ch.is_whitespace() && !OPENING_SYMBOLS.contains(ch) && *ch != '"')
    else {
        return;
    };
    let mut upper = ch.to_uppercase();
    if let (Some(single), None) = (upper.next(), upper.next()) {
        let start = at + offset;
        out.replace_range(
            start..start + ch.len_utf8(),
            single.encode_utf8(&mut [0; 4]),
        );
    }
}

fn between_digits(text: &str, start: usize, end: usize) -> bool {
    let previous = text[..start].trim_end_matches(SPACES).chars().next_back();
    let next = text[skip_spaces(text, end)..].chars().next();
    previous.is_some_and(|ch| ch.is_ascii_digit()) && next.is_some_and(|ch| ch.is_ascii_digit())
}

pub(super) fn triggers(
    command: &Command,
    matcher: &Matcher,
    text: &str,
    start: usize,
    end: usize,
) -> bool {
    match command.trigger {
        Trigger::Always => true,
        Trigger::NotBetweenDigits => !between_digits(text, start, end),
        Trigger::PhraseEnd => at_phrase_end(matcher, text, end),
        Trigger::PrefixOnly => false,
    }
}
