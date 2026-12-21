use super::marks::SPLIT_WORDS;
use super::matcher::{is_whole_word, matcher_for, normalize_phrase};
use super::render::render;
use super::rules::{
    at_phrase_end, capitalize_at, opens_dictation, preceding_word, set_off_by_commas, triggers,
    Preceding,
};
use super::types::Placement;
use super::SpokenPunctuationTrigger as Trigger;

/// Replace spoken punctuation commands with their symbols for the transcript
/// language (English, German, French, Spanish, Italian, Portuguese, Dutch,
/// Polish; regional codes such as `de-AT` use their base table).
///
/// Returns `None` for other or unknown languages, or when nothing changed.
pub(crate) fn apply_spoken_punctuation(
    text: &str,
    transcript_language: Option<&str>,
) -> Option<String> {
    let matcher = matcher_for(transcript_language)?;
    let mut out = String::with_capacity(text.len());
    let mut cursor = 0usize;
    let mut changed = false;
    let mut search = 0usize;
    let mut sentence_starts = Vec::new();
    while let Some(found) = matcher.regex.find_at(text, search) {
        if !is_whole_word(text, found.start(), found.end()) {
            // A phrase inside a longer word ("Querstrich Punkt") must not hide
            // a command that starts later in it.
            search = found.start()
                + text[found.start()..]
                    .chars()
                    .next()
                    .map_or(1, char::len_utf8);
            continue;
        }
        search = found.end();
        if found.start() < cursor {
            continue;
        }
        let Some(command) = matcher.command(found.as_str()) else {
            continue;
        };
        let before = &text[cursor..found.start()];
        let copied_from = out.len();
        let mut starts_sentence = false;
        match preceding_word(before, command, found.as_str(), matcher.language) {
            Preceding::Escape(start) => {
                out.push_str(&before[..start]);
                out.push_str(found.as_str());
                cursor = found.end();
                changed = true;
                continue;
            }
            Preceding::Prefix(start) => out.push_str(&before[..start]),
            Preceding::Article => {
                let matched = normalize_phrase(found.as_str());
                if SPLIT_WORDS
                    .iter()
                    .any(|split| normalize_phrase(split) == matched)
                {
                    if let Some((space, ch)) = found
                        .as_str()
                        .char_indices()
                        .rev()
                        .find(|(_, ch)| ch.is_whitespace())
                    {
                        search = found.start() + space + ch.len_utf8();
                    }
                }
                continue;
            }
            Preceding::Other if opens_dictation(command, text, found.start(), found.end()) => {
                continue;
            }
            Preceding::Other => {
                starts_sentence = command.trigger == Trigger::PhraseEnd
                    && !at_phrase_end(matcher, text, found.end())
                    && set_off_by_commas(before, text, found.end(), matcher.language);
                if !starts_sentence && !triggers(command, matcher, text, found.start(), found.end())
                {
                    continue;
                }
                out.push_str(before);
            }
        }
        cursor = render(&mut out, text, found.end(), command, copied_from);
        if starts_sentence {
            sentence_starts.push(out.len());
        }
        search = search.max(cursor);
        changed = true;
    }
    if !changed {
        return None;
    }
    out.push_str(&text[cursor..]);
    for at in sentence_starts.into_iter().rev() {
        capitalize_at(&mut out, at);
    }
    Some(out)
}

/// The line or paragraph break a whole phrase names in the transcript
/// language, for voice commands. `phrase` is already lowercase with single
/// spaces. Prefix-only phrases are not offered.
pub(in crate::writing) fn break_for_phrase(
    phrase: &str,
    transcript_language: Option<&str>,
) -> Option<&'static str> {
    let command = matcher_for(transcript_language)?.commands.get(phrase)?;
    (command.placement == Placement::Break
        && command.trigger == Trigger::Always
        && command.symbol.chars().all(|ch| ch == '\n'))
    .then_some(command.symbol)
}

/// The transcript language's escape word ("literal"), for voice commands.
pub(in crate::writing) fn escape_word(transcript_language: Option<&str>) -> Option<&'static str> {
    matcher_for(transcript_language).map(|matcher| matcher.language.escape)
}
