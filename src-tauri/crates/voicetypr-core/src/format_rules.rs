use super::{
    has_alnum, FormatOptions, PauseHint, ABBREVIATIONS, CLOSING_PUNCTUATION, GERMAN_ABBREVIATIONS,
    OPENING_PUNCTUATION, PARAGRAPH_MIN_AUDIO_MS, PARAGRAPH_MIN_GAP_MS, PARAGRAPH_MIN_TAIL_WORDS,
    PARAGRAPH_MIN_WORDS, PARAGRAPH_MIN_WORDS_BETWEEN_BREAKS, STUTTERS,
};

use transcript_text::DisfluencyPolicy;

#[derive(Debug, Clone)]
pub(super) struct Token {
    pub(super) text: String,
    /// Original separator, retained for French typography (no English rewrites).
    spacing_before: String,
    /// Index of the word this token belongs to in the line, counting alphanumeric tokens.
    idx: usize,
}

pub(super) fn tokenize(line: &str) -> Vec<Token> {
    let mut tokens = Vec::new();
    let mut words = 0usize;
    let mut offset = 0;
    let mut previous_end = 0;
    for part in line.split(' ') {
        let start = offset;
        offset += part.len() + 1;
        if part.is_empty() {
            continue;
        }
        let spacing_before = line[previous_end..start].to_string();
        previous_end = start + part.len();
        if has_alnum(part) {
            tokens.push(Token {
                text: part.to_string(),
                spacing_before,
                idx: words,
            });
            words += 1;
        } else {
            tokens.push(Token {
                text: part.to_string(),
                spacing_before,
                idx: words.saturating_sub(1),
            });
        }
    }
    tokens
}

/// Formats one line with independent filler and stutter removal controls.
/// Returns the text and whether the next line starts a sentence.
pub(super) fn format_line_with_disfluency(
    line: &str,
    starts_sentence: bool,
    pauses: &[PauseHint],
    opts: &FormatOptions<'_>,
    remove_fillers: bool,
    remove_stutters: bool,
) -> (String, bool) {
    if line.trim().is_empty() {
        return (line.to_string(), starts_sentence);
    }
    // Code, tables and other structured lines stay exactly as the engine wrote them.
    if transcript_text::line_has_structural_guard(line) {
        return (line.to_string(), false);
    }

    let trailing_space = line.ends_with(' ');
    let mut tokens = tokenize(line);
    let english = is_english(opts.language);
    let language = language_base(opts.language);

    if (remove_fillers || remove_stutters) && english {
        tokens = strip_disfluencies(
            tokens,
            starts_sentence,
            opts.protected_terms,
            remove_fillers,
            remove_stutters,
        );
    }
    if !opts.engine_casing_native && english {
        capitalize_tokens(
            &mut tokens,
            starts_sentence,
            english,
            &language,
            opts.protected_terms,
        );
    }

    let breaks = if opts.paragraphs {
        paragraph_breaks(&tokens, pauses, opts)
    } else {
        Vec::new()
    };

    let mut out = String::with_capacity(line.len() + 4);
    for (index, token) in tokens.iter().enumerate() {
        if index > 0 {
            out.push_str(if breaks.contains(&(index - 1)) {
                "\n\n"
            } else if transcript_text::is_french(Some(opts.language)) {
                &token.spacing_before
            } else {
                " "
            });
        }
        out.push_str(&token.text);
    }
    if out.is_empty() {
        return (line.to_string(), starts_sentence);
    }
    if trailing_space {
        out.push(' ');
    }
    let next_starts = tokens
        .last()
        .map_or(starts_sentence, |t| ends_sentence(&t.text, &language));
    (out, next_starts)
}

// --- language gates ---------------------------------------------------------

fn language_base(language: &str) -> String {
    language
        .trim()
        .split(['-', '_'])
        .next()
        .unwrap_or("")
        .to_ascii_lowercase()
}

pub fn is_english(language: &str) -> bool {
    language_base(language) == "en"
}

// --- token anatomy ----------------------------------------------------------

/// Splits a token into (leading punctuation, core, trailing punctuation). The
/// core runs from the first to the last letter/digit, so interior punctuation
/// ("e.g", "uh-huh", "don't") stays inside it.
fn split_token(token: &str) -> (&str, &str, &str) {
    let Some(first) = token.char_indices().find(|(_, c)| c.is_alphanumeric()) else {
        return (token, "", "");
    };
    let last = token
        .char_indices()
        .rev()
        .find(|(_, c)| c.is_alphanumeric())
        .map(|(index, c)| index + c.len_utf8())
        .unwrap_or(token.len());
    (&token[..first.0], &token[first.0..last], &token[last..])
}

/// Sentence punctuation/quotes may surround speech; flag/path/identifier
/// attachments must not make their inner core look like a standalone word.
fn has_prose_boundaries(lead: &str, trail: &str) -> bool {
    lead.chars().all(|c| OPENING_PUNCTUATION.contains(&c))
        && trail.chars().all(|c| {
            CLOSING_PUNCTUATION.contains(&c)
                || matches!(c, '.' | ',' | '!' | '?' | ';' | ':' | '…' | '—' | '–')
        })
}

fn is_wordlike(core: &str) -> bool {
    !core.is_empty()
        && core
            .chars()
            .all(|c| c.is_alphabetic() || matches!(c, '\'' | '’' | '-'))
}

fn is_protected_word(core: &str, protected_terms: &[String]) -> bool {
    protected_terms
        .iter()
        .any(|term| term.split_whitespace().any(|word| word == core))
}

/// True when the token ends a sentence. Abbreviations, initials, numbers,
/// ellipses, URLs and emails do not.
pub(super) fn ends_sentence(token: &str, language: &str) -> bool {
    let trimmed = token.trim_end_matches(CLOSING_PUNCTUATION);
    if trimmed.ends_with("..") || trimmed.ends_with('…') {
        return false;
    }
    if trimmed.contains("://") || trimmed.contains('@') {
        return false;
    }
    match trimmed.chars().last() {
        Some('!' | '?') => true,
        Some('।' | '۔') => matches!(language, "bn" | "hi" | "ur"),
        Some('.') => {
            let body = trimmed.trim_end_matches('.');
            if body.is_empty() || body.contains('.') {
                return false;
            }
            let (_, core, _) = split_token(body);
            if core.is_empty() || core.chars().all(|c| c.is_ascii_digit()) {
                return false;
            }
            if core.chars().count() == 1 && core.chars().all(char::is_alphabetic) {
                return false;
            }
            let lowercase = core.to_lowercase();
            !(ABBREVIATIONS.contains(&lowercase.as_str())
                || language == "de" && GERMAN_ABBREVIATIONS.contains(&lowercase.as_str()))
        }
        _ => false,
    }
}

fn at_sentence_start(out: &[Token], line_starts_sentence: bool) -> bool {
    match out.last() {
        Some(last) => ends_sentence(&last.text, "en"),
        None => line_starts_sentence,
    }
}

// --- capitals ---------------------------------------------------------------

/// Upper-cases the first letter of `token` when that is safe. Returns whether it changed.
fn capitalize_token(token: &mut String, protected_terms: &[String]) -> bool {
    let (lead, core, trail) = split_token(token);
    if !has_prose_boundaries(lead, trail) || !is_wordlike(core) {
        return false;
    }
    let mut chars = core.chars();
    let Some(first) = chars.next() else {
        return false;
    };
    let rest = chars.as_str();
    if !first.is_lowercase() || rest.chars().any(char::is_uppercase) {
        return false;
    }
    if is_protected_word(core, protected_terms) {
        return false;
    }
    let upper: String = first.to_uppercase().collect();
    if upper.chars().count() != 1 {
        return false;
    }
    *token = format!("{lead}{upper}{rest}{trail}");
    true
}

/// "i", "i'm", "i've", "i'll", "i'd" → "I...". Returns whether it changed.
fn capitalize_standalone_i(token: &mut String, protected_terms: &[String]) -> bool {
    let (lead, core, trail) = split_token(token);
    if !has_prose_boundaries(lead, trail)
        || lead.contains(['(', '['])
        || is_protected_word(core, protected_terms)
    {
        return false;
    }
    let lowered = core.replace('’', "'");
    if !matches!(lowered.as_str(), "i" | "i'm" | "i've" | "i'll" | "i'd") {
        return false;
    }
    let rest = &core[1..];
    *token = format!("{lead}I{rest}{trail}");
    true
}

pub(super) fn capitalize_tokens(
    tokens: &mut [Token],
    starts_sentence: bool,
    english: bool,
    language: &str,
    protected_terms: &[String],
) {
    let mut at_start = starts_sentence;
    for token in tokens.iter_mut() {
        if at_start {
            capitalize_token(&mut token.text, protected_terms);
        }
        if english {
            capitalize_standalone_i(&mut token.text, protected_terms);
        }
        at_start = ends_sentence(&token.text, language);
    }
}

// --- fillers and stutters ---------------------------------------------------

fn is_filler(core: &str, trail: &str, sentence_start: bool, word_follows: bool) -> bool {
    if DisfluencyPolicy::RemoveHesitations.removes(core) {
        return true;
    }
    // ASR often sentence-cases a hesitation that opens a sentence ("Um,", "Uh.",
    // "Um so"). Never fold all caps (ER/UM), and keep even "Er" because it may be a name.
    sentence_start
        && (trail.starts_with([',', '.', '!', '?']) || (trail.is_empty() && word_follows))
        && matches!(core, "Um" | "Umm" | "Uh" | "Uhh" | "Erm")
}

fn contains_quantity(text: &str) -> bool {
    text.chars().any(char::is_numeric)
}

/// Spelled-out cardinals: "five mm" is a unit, not a hesitation.
fn is_number_word(core: &str) -> bool {
    const NUMBER_WORDS: &[&str] = &[
        "zero",
        "one",
        "two",
        "three",
        "four",
        "five",
        "six",
        "seven",
        "eight",
        "nine",
        "ten",
        "eleven",
        "twelve",
        "thirteen",
        "fourteen",
        "fifteen",
        "sixteen",
        "seventeen",
        "eighteen",
        "nineteen",
        "twenty",
        "thirty",
        "forty",
        "fifty",
        "sixty",
        "seventy",
        "eighty",
        "ninety",
        "hundred",
        "thousand",
        "million",
        "half",
        "quarter",
        "dozen",
    ];
    NUMBER_WORDS.contains(&core.to_lowercase().as_str())
}

/// "th-" before "the", "I-" before "I": a word cut off and restarted.
fn is_cut_off_fragment(token: &str, next: Option<&Token>, protected_terms: &[String]) -> bool {
    let (lead, core, trail) = split_token(token);
    if !lead.is_empty()
        || core.is_empty()
        || trail.is_empty()
        || !trail.chars().all(|c| c == '-')
        || !core.chars().all(char::is_alphabetic)
        || is_protected_word(token, protected_terms)
        || is_protected_word(core, protected_terms)
    {
        return false;
    }
    let Some(next) = next else {
        return false;
    };
    let (next_lead, next_core, next_trail) = split_token(&next.text);
    // Preserve grades/blood types before lowercase words, but allow "B- But".
    // Pronoun restarts also accept lowercase "i" before casing runs.
    if core.chars().count() <= 2
        && core.chars().all(char::is_uppercase)
        && !next_core.chars().next().is_some_and(char::is_uppercase)
        && !(core == "I"
            && matches!(
                next_core.to_lowercase().replace('’', "'").as_str(),
                "i" | "i'm" | "i've" | "i'll" | "i'd"
            ))
    {
        return false;
    }
    has_prose_boundaries(next_lead, next_trail)
        && is_wordlike(next_core)
        && next_core.to_lowercase().starts_with(&core.to_lowercase())
}

struct FillerState {
    recapitalize_next: bool,
    pending_lead: String,
}

fn has_paired_wrapper(lead: &str, trail: &str) -> bool {
    [
        ('"', '"'),
        ('\'', '\''),
        ('“', '”'),
        ('‘', '’'),
        ('(', ')'),
        ('[', ']'),
        ('«', '»'),
    ]
    .iter()
    .any(|(open, close)| lead.contains(*open) && trail.contains(*close))
}

fn strip_disfluencies(
    tokens: Vec<Token>,
    starts_sentence: bool,
    protected_terms: &[String],
    remove_fillers: bool,
    remove_stutters: bool,
) -> Vec<Token> {
    let mut out: Vec<Token> = Vec::with_capacity(tokens.len());
    let mut state = FillerState {
        recapitalize_next: false,
        pending_lead: String::new(),
    };

    for (index, token) in tokens.iter().enumerate() {
        let next = tokens.get(index + 1);
        let (lead, core, trail) = split_token(&token.text);

        let removable_filler = remove_fillers
            && has_prose_boundaries(lead, trail)
            && !has_paired_wrapper(lead, trail)
            && is_filler(
                core,
                trail,
                at_sentence_start(&out, starts_sentence),
                next.is_some_and(|n| is_wordlike(split_token(&n.text).1)),
            )
            && !is_protected_word(core, protected_terms)
            && !((core.eq_ignore_ascii_case("mm") || core.eq_ignore_ascii_case("um"))
                && (out.last().is_some_and(|prev| contains_quantity(&prev.text))
                    || next.is_some_and(|n| n.text.starts_with(char::is_numeric))))
            && !(core.eq_ignore_ascii_case("mm")
                && out.last().is_some_and(|prev| {
                    let (_, prev_core, prev_trail) = split_token(&prev.text);
                    prev_trail.is_empty() && is_number_word(prev_core)
                }));

        if removable_filler {
            let was_start = at_sentence_start(&out, starts_sentence);
            // A sentence end the filler carried ("went uh.") moves to the word before it.
            let carried_end = trail
                .chars()
                .find(|c| matches!(c, '.' | '!' | '?'))
                .filter(|_| !trail.contains(".."));
            let mut sentence_ended = false;
            if let Some(end) = carried_end {
                if let Some(prev) = out.last_mut() {
                    if !prev.text.ends_with(['.', '!', '?', '…']) {
                        let kept = prev.text.trim_end_matches([',', ';', ':']).len();
                        prev.text.truncate(kept);
                        prev.text.push(end);
                    }
                    sentence_ended = true;
                }
            }
            if was_start || sentence_ended {
                state.recapitalize_next = true;
            }
            if !lead.is_empty() {
                state.pending_lead = lead.to_string();
            }
            continue;
        }

        if remove_stutters && is_cut_off_fragment(&token.text, next, protected_terms) {
            if at_sentence_start(&out, starts_sentence) {
                state.recapitalize_next = true;
            }
            continue;
        }

        push_with_repeat_check(
            &mut out,
            token.clone(),
            starts_sentence,
            &mut state,
            protected_terms,
            remove_stutters,
        );
    }
    out
}

fn push_with_repeat_check(
    out: &mut Vec<Token>,
    mut token: Token,
    starts_sentence: bool,
    state: &mut FillerState,
    protected_terms: &[String],
    remove_stutters: bool,
) {
    if remove_stutters {
        if let Some(last) = out.last() {
            let (last_lead, last_core, last_trail) = split_token(&last.text);
            let (lead, core, trail) = split_token(&token.text);
            let opens_sentence = at_sentence_start(&out[..out.len() - 1], starts_sentence);
            let lowercase = |word: &str| !word.chars().any(char::is_uppercase);
            let lower_after_first = |word: &str| !word.chars().skip(1).any(char::is_uppercase);
            let titlecase =
                |word: &str| word.starts_with(char::is_uppercase) && lower_after_first(word);
            let pronoun_i = |word: &str| {
                word == "I"
                    || (["I'", "I\u{2019}"].iter().any(|i| word.starts_with(i))
                        && lower_after_first(word))
            };
            // Keep meaningful case changes ("an A a week ago") and names said twice
            // ("Bora Bora"). A lowercase pair, "I I", "I'm I'm", a titlecase pair of
            // an article or "we", and a sentence-initial titlecase -> lowercase pair
            // are stutters.
            let stutter_case = (last_core == core
                && (lowercase(core)
                    || pronoun_i(core)
                    || (titlecase(core)
                        && ["the", "an", "we"].contains(&core.to_lowercase().as_str()))))
                || (opens_sentence && titlecase(last_core) && lowercase(core));
            if last_lead.is_empty()
                && last_trail.is_empty()
                && lead.is_empty()
                && has_prose_boundaries("", trail)
                && !last_core.is_empty()
                && last_core
                    .chars()
                    .all(|c| c.is_alphabetic() || c == '\'' || c == '\u{2019}')
                && last_core.eq_ignore_ascii_case(core)
                && STUTTERS.contains(&last_core.to_lowercase().replace('\u{2019}', "'").as_str())
                && !is_protected_word(core, protected_terms)
                && !is_protected_word(last_core, protected_terms)
                && stutter_case
            {
                out.pop();
                if at_sentence_start(out, starts_sentence) {
                    state.recapitalize_next = true;
                }
            }
        }
    }

    if state.recapitalize_next {
        capitalize_token(&mut token.text, protected_terms);
        state.recapitalize_next = false;
    }
    if !state.pending_lead.is_empty() {
        token.text = format!("{}{}", state.pending_lead, token.text);
        state.pending_lead.clear();
    }
    out.push(token);
}

// --- paragraphs -------------------------------------------------------------

/// Positions `j` where a paragraph break goes between `tokens[j]` and `tokens[j + 1]`.
fn paragraph_breaks(
    tokens: &[Token],
    pauses: &[PauseHint],
    opts: &FormatOptions<'_>,
) -> Vec<usize> {
    if pauses.is_empty() {
        return Vec::new();
    }
    let long_take = tokens.len() >= PARAGRAPH_MIN_WORDS
        || opts
            .audio_duration_ms
            .is_some_and(|ms| ms >= PARAGRAPH_MIN_AUDIO_MS);
    if !long_take {
        return Vec::new();
    }

    let mut hints: Vec<PauseHint> = pauses
        .iter()
        .copied()
        .filter(|hint| hint.gap_ms >= PARAGRAPH_MIN_GAP_MS && hint.words_before > 0)
        .collect();
    hints.sort_by_key(|hint| hint.words_before);

    let mut breaks: Vec<usize> = Vec::new();
    let mut last_break: isize = -1;
    for hint in hints {
        let after = tokens.partition_point(|token| token.idx < hint.words_before);
        if after == 0 || after >= tokens.len() {
            continue;
        }
        let j = after - 1;
        if breaks.last() == Some(&j)
            || !ends_sentence(&tokens[j].text, &language_base(opts.language))
        {
            continue;
        }
        if (j as isize) - last_break < PARAGRAPH_MIN_WORDS_BETWEEN_BREAKS as isize {
            continue;
        }
        if tokens.len() - after < PARAGRAPH_MIN_TAIL_WORDS {
            continue;
        }
        breaks.push(j);
        last_break = j as isize;
    }
    breaks
}
