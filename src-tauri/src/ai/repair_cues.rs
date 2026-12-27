//! Take-back detection shared by the Polish skip gate and speculative Polish.
//! Every function expects lowercased text.

use transcript_text::words_contain_phrase;

pub(crate) fn word_tokens(lower: &str) -> Vec<&str> {
    lower
        .split(|c: char| !c.is_alphanumeric() && c != '_')
        .filter(|w| !w.is_empty())
        .collect()
}

pub(crate) fn contains_any_phrase(words: &[&str], phrases: &[&str]) -> bool {
    phrases
        .iter()
        .any(|phrase| words_contain_phrase(words, phrase))
}

/// The text before and after each whole-word occurrence of `phrase`.
pub(crate) fn whole_matches<'a>(
    lower: &'a str,
    phrase: &'a str,
) -> impl Iterator<Item = (&'a str, &'a str)> + 'a {
    let part_of_word = |c: char| c.is_alphanumeric() || c == '_';
    lower
        .match_indices(phrase)
        .filter_map(move |(start, found)| {
            let before = &lower[..start];
            let after = &lower[start + found.len()..];
            (!before.ends_with(part_of_word) && !after.starts_with(part_of_word))
                .then_some((before, after))
        })
}

/// A hyphen used as a dash: `wait - tuesday`, but not `wait-list`.
fn starts_with_spaced_hyphen(after: &str) -> bool {
    after.starts_with(char::is_whitespace) && after.trim_start().starts_with('-')
}

/// "wait" is also an ordinary verb ("I will wait here."), so it is a take-back
/// only when punctuation sets it apart: after any mark ("Monday. Wait Tuesday")
/// or before a pause ("Monday wait, Tuesday").
pub(crate) fn has_repair_wait(lower: &str) -> bool {
    whole_matches(lower, "wait").any(|(before, after)| {
        before
            .trim_end()
            .ends_with(['.', '!', '?', ',', ';', ':', '-', '–', '—', '…'])
            || after
                .trim_start()
                .starts_with([',', ';', ':', '–', '—', '…'])
            || starts_with_spaced_hyphen(after)
    })
}

/// "cancel that" is a take-back only when it ends its clause; "cancel that
/// meeting" is an ordinary request.
pub(crate) fn has_clause_ending_cancel_that(lower: &str) -> bool {
    whole_matches(lower, "cancel that").any(|(_, after)| {
        let rest = after.trim_start();
        rest.is_empty()
            || rest.starts_with([
                ',', '.', '!', '?', ';', ':', '—', '–', '…', ')', ']', '"', '\'', '”', '’',
            ])
            || starts_with_spaced_hyphen(after)
    })
}

#[cfg(test)]
#[path = "repair_cues_tests.rs"]
mod tests;
