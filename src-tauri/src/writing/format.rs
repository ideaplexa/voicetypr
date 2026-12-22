//! Shared local formatting stage.
//!
//! Runs for every engine when Polish is off or falls back (and the take is not
//! a literal snippet): per-line spacing, English sentence-start capitals and standalone "i",
//! optional filler/stutter removal and pause-based paragraph breaks.
//!
//! The stage is pure (no I/O, no settings, no logging of text) and idempotent:
//! formatting its own output changes nothing. Anything that looks like code, a
//! URL, an email or a mixed-case brand name is left alone; when in doubt a rule
//! does nothing.

use std::borrow::Cow;

use super::WritingSettings;
use crate::transcription::{TranscriptionResult, TranscriptionSegment, TranscriptionWord};
#[path = "format_rules.rs"]
mod format_rules;

use self::format_rules::format_line;
pub(super) use self::format_rules::is_english;

/// A paragraph needs a silence at least this long (milliseconds).
pub const PARAGRAPH_MIN_GAP_MS: u64 = 1_500;
/// A take is "long" at this many seconds of audio ...
pub const PARAGRAPH_MIN_AUDIO_MS: u64 = 30_000;
/// ... or this many words.
pub const PARAGRAPH_MIN_WORDS: usize = 60;
/// At most one break per this many words.
pub const PARAGRAPH_MIN_WORDS_BETWEEN_BREAKS: usize = 40;
/// A break is skipped when fewer words than this would follow it.
pub const PARAGRAPH_MIN_TAIL_WORDS: usize = 6;

const FILLERS: &[&str] = &["um", "umm", "uh", "uhh", "erm", "er"];
// A word said twice in a row is collapsed only when it is on this closed list:
// function words whose double carries nothing in English, so one copy says it
// all. Articles ("the the", "an an"), the pronoun "I" and subject pronouns
// ("we we", "they they", "he he", "she she"), their contractions ("I'm I'm",
// "it's it's", "that's that's"), possessive determiners ("our our", "your
// your", "their their"), conjunctions ("but but", "or or", "if if", "because
// because", "when when", "where where", "though though", "although although",
// "unless unless"), "how"/"which", demonstratives ("this this", "these these",
// "those those"), the modals "would", "could", "should", "am", and "just".
// Left off because a double can be meant: "my" ("My my, look at that"),
// "might" ("Might might win"), "while" ("worth your while while it lasts").
// Everything else is kept, because a double outside this list can carry
// information and cannot be told from a stutter: numbers and digits ("five
// five five", "double oh oh seven", "nineteen nineteen", "5 5"), letters ("a a
// a batteries", "x x l", "A A meeting", so "a a" is kept even as an article),
// emphasis ("very very", "so so", "long long ago", "no no"), answers ("yes
// yes"), grammar that doubles ("had had", "that that", "is is", "come in in
// June", "it's not not true", "what it does does matter"), reduplications
// ("bye bye", "Bora Bora"), and command or code words ("dash dash", "enter
// enter"). A comma between two copies is kept: "If you can, can you help?".
// Prefer speech to deletion.
const STUTTERS: &[&str] = &[
    "the", "an", "i", "we", "they", "he", "she", "i'm", "i've", "i'll", "i'd", "we're", "we've",
    "we'll", "they're", "they've", "they'll", "he's", "she's", "it's", "that's", "there's",
    "you're", "you've", "you'll", "our", "your", "their", "but", "or", "if", "because", "when",
    "where", "though", "although", "unless", "how", "which", "this", "these", "those", "would",
    "could", "should", "am", "just",
];
/// Words whose trailing period does not end a sentence.
pub(super) const ABBREVIATIONS: &[&str] = &[
    "mr", "mrs", "ms", "dr", "prof", "sr", "jr", "st", "mt", "vs", "etc", "inc", "ltd", "co",
    "corp", "dept", "est", "fig", "no", "nr", "vol", "approx", "gen", "sen", "rep", "gov", "lt",
    "col", "capt", "sgt", "hon", "rev", "pres", "al", "ca", "bzw", "usw", "min", "max", "tel",
];
/// Additional abbreviations for German transcripts only.
const GERMAN_ABBREVIATIONS: &[&str] = &[
    "ggf", "bzw", "usw", "z.b", "zb", "d.h", "u.a", "u.u", "o.ä", "vgl", "bspw", "evtl", "inkl",
    "zzgl", "abzgl", "sog", "ca", "etc", "abs", "lit", "nr", "hr", "fr", "dr", "prof", "mag",
    "dipl", "ing", "str", "tel", "jh", "jhd", "mio", "mrd", "bzgl", "lt", "vs", "max", "min",
    "insb", "allg", "betr", "spez", "urspr", "verh", "verw", "zit", "zz", "zt", "ff",
];
/// Characters that may open a token before its first letter ("(hello", "“hello").
const OPENING_PUNCTUATION: &[char] = &['"', '\'', '“', '‘', '(', '[', '«', '¿', '¡'];
/// Characters that may close a sentence after its terminal punctuation.
const CLOSING_PUNCTUATION: &[char] = &['"', '\'', '”', '’', ')', ']', '}', '»'];

/// A pause in the audio, located by the number of words spoken before it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PauseHint {
    /// Alphanumeric whitespace-separated words that precede the pause (see [`count_words`]).
    pub words_before: usize,
    pub gap_ms: u64,
}

#[derive(Debug, Clone, Copy, Default)]
pub struct FormatOptions<'a> {
    /// Spoken/transcript language code ("en", "en-US", "es", ...); empty when unknown.
    pub language: &'a str,
    pub paragraphs: bool,
    pub remove_fillers: bool,
    /// Opt-in inline editing commands ("scratch that", "delete last word", etc.).
    pub editing_commands: bool,
    /// True when `spoken_punctuation` already ran upstream, so inline
    /// `"new line"` / `"new paragraph"` (and their `"literal ..."` escapes)
    /// are not double-applied.
    pub spoken_punctuation: bool,
    /// The engine already produces its own casing (Parakeet, Soniox, Deepgram):
    /// sentence-start capitals and "i" are left to it.
    pub engine_casing_native: bool,
    /// Audio length of the take, when known.
    pub audio_duration_ms: Option<u64>,
    /// Custom words and replacement targets whose spelling must not be changed.
    pub protected_terms: &'a [String],
}

/// A span of text with optional timing (a segment or a word).
#[derive(Debug, Clone, Copy)]
pub struct TimedSpan<'a> {
    pub text: &'a str,
    pub start_ms: Option<u64>,
    pub end_ms: Option<u64>,
}

/// Number of whitespace-separated tokens that contain a letter or digit.
/// Punctuation-only tokens ("-", "—") are not words, so engines that space
/// punctuation differently still agree on the count.
pub fn count_words(text: &str) -> usize {
    text.split_whitespace().filter(|t| has_alnum(t)).count()
}

fn has_alnum(token: &str) -> bool {
    token.chars().any(char::is_alphanumeric)
}

/// Turn timed spans into pause hints. Returns nothing unless the spans carry
/// exactly the words of the text being formatted (`expected_words`), so a
/// text that was rewritten after transcription never gets misplaced breaks.
pub fn pause_hints_from_spans(spans: &[TimedSpan<'_>], expected_words: usize) -> Vec<PauseHint> {
    if spans.len() < 2 {
        return Vec::new();
    }
    let total: usize = spans.iter().map(|span| count_words(span.text)).sum();
    if total != expected_words {
        return Vec::new();
    }

    let mut hints = Vec::new();
    let mut words = 0usize;
    for (index, span) in spans.iter().enumerate() {
        words += count_words(span.text);
        let Some(next) = spans.get(index + 1) else {
            break;
        };
        if let (Some(end), Some(next_start)) = (span.end_ms, next.start_ms) {
            if next_start > end {
                hints.push(PauseHint {
                    words_before: words,
                    gap_ms: next_start - end,
                });
            }
        }
    }
    hints
}

/// Pause hints for `text` from a transcription's word or segment timings.
/// Words are preferred when every one carries a time; otherwise segments.
pub fn pause_hints_for_transcription(
    text: &str,
    transcription: &TranscriptionResult,
) -> Vec<PauseHint> {
    if text.contains('\n') {
        return Vec::new();
    }
    let expected = count_words(text);

    if let Some(words) = transcription.words.as_deref() {
        if words.len() > 1 {
            let spans: Vec<TimedSpan<'_>> = words
                .iter()
                .map(|word: &TranscriptionWord| TimedSpan {
                    text: word.text.as_str(),
                    start_ms: word.start_ms,
                    end_ms: word.end_ms,
                })
                .collect();
            let hints = pause_hints_from_spans(&spans, expected);
            if !hints.is_empty() {
                return hints;
            }
        }
    }

    if let Some(segments) = transcription.segments.as_deref() {
        let spans: Vec<TimedSpan<'_>> = segments
            .iter()
            .map(|segment: &TranscriptionSegment| TimedSpan {
                text: segment.text.as_str(),
                start_ms: segment.start_ms,
                end_ms: segment.end_ms,
            })
            .collect();
        return pause_hints_from_spans(&spans, expected);
    }
    Vec::new()
}

/// Audio length of a take: the recorded duration, else where the last timed span ends.
pub fn audio_duration_ms(transcription: &TranscriptionResult) -> Option<u64> {
    transcription.timings.audio_duration_ms.or_else(|| {
        let segment_end = transcription
            .segments
            .as_deref()
            .and_then(|segments| segments.iter().filter_map(|s| s.end_ms).max());
        let word_end = transcription
            .words
            .as_deref()
            .and_then(|words| words.iter().filter_map(|w| w.end_ms).max());
        segment_end.max(word_end)
    })
}

/// Engines whose own output is already cased and punctuated.
pub fn engine_has_native_casing(engine: &str) -> bool {
    matches!(
        engine.trim().to_ascii_lowercase().as_str(),
        "parakeet" | "soniox" | "deepgram" | "assemblyai"
    )
}

/// What the pipeline decides before running the stage.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(crate) struct FormatStageSettings {
    pub paragraphs: bool,
    pub remove_fillers: bool,
    pub editing_commands: bool,
    pub spoken_punctuation: bool,
}

/// The stage runs only for deterministic output: never for a literal snippet
/// and never when Polish rewrites the text itself.
pub(crate) fn should_run_format_stage(literal_locked: bool, polish_runs: bool) -> bool {
    !literal_locked && !polish_runs
}

/// Personal spellings, plus pack spellings whose exact casing is significant.
pub(crate) fn protected_terms(
    settings: &WritingSettings,
    transcript_language: Option<&str>,
) -> Vec<String> {
    super::vocabulary::case_protected_vocabulary_terms(settings, transcript_language)
}

/// Lowercase alphanumeric tokens for unknown-language inference. Apostrophes
/// stay inside contractions so "i'm" and "let's" are stronger evidence than
/// short words shared across European languages.
fn inference_words(text: &str) -> Vec<String> {
    use unicode_normalization::{char::is_combining_mark, UnicodeNormalization};
    text.to_lowercase()
        .replace('\u{2019}', "'")
        .nfkd()
        .filter(|c| !is_combining_mark(*c))
        .collect::<String>()
        .split(|c: char| !(c.is_alphanumeric() || c == '\''))
        .map(|word| word.trim_matches('\'').to_string())
        .filter(|word| word.chars().any(char::is_alphanumeric))
        .collect()
}

/// Auto-detecting engines can leave the language unknown. Only then infer
/// English from unambiguous evidence: at least two distinct English-only
/// function or contraction markers and no competing German, French, Spanish,
/// Italian, Portuguese, Dutch or Polish function-word cue. Shared short words
/// such as German "war"/"in" must never count toward English.
fn inferred_english_language<'a>(text: &str, language: Option<&'a str>) -> Option<&'a str> {
    const STRICT_ENGLISH_MARKERS: &str = "the that this these those there their they them what \
        when where which who whom whose why how with without within from about because before \
        after through would could should not have has having be been being did doing done \
        don't doesn't didn't can't cannot won't isn't aren't wasn't weren't i'm i've i'll i'd \
        you're you've you'll you'd we're we've we'll we'd they're they've they'll they'd it's \
        that's there's what's let's";
    const NON_ENGLISH_INFERENCE_CUES: &str = concat!(
        "der die und das ist nicht ein eine zu den von mit sich des auf für im dem auch es ",
        "werden wird sind aus bei oder nach wie einen einer wurde kann ",
        "le la les et des est une du que qui dans pour pas sur au il plus par sont ce avec se ou ",
        "mais aux cette leur été ont ",
        "el la los las y que en es del por con una un para se su al lo como más pero sus son fue ",
        "ha este esta también muy hay entre ",
        "il la di che e è un una per del della sono non con si gli le nel da al dei delle anche ",
        "più alla come questo ha ma degli ",
        "o a os as de que e não do da dos das em um uma para com no na por se como ao à foi são ",
        "também ser seu sua mais pelo pela ele ela isso esse essa muito nos ou ",
        "de het een en van is dat op te in zijn niet met voor die er aan ook als door worden ",
        "wordt bij naar om dan maar kan dit hun ",
        "i w na się z nie do to że jest jak po od przez dla są ale co tak może oraz który ",
        "która które ich jego był była było przy jako jej tym tego czy lub także już tylko ze ",
        "we został została można bardzo ",
        // Frequent false friends and German words absent from the compact list above.
        "war in an is was hat will man so um am er"
    );
    static STRICT_ENGLISH: std::sync::LazyLock<std::collections::BTreeSet<String>> =
        std::sync::LazyLock::new(|| {
            inference_words(STRICT_ENGLISH_MARKERS)
                .into_iter()
                .collect()
        });
    static NON_ENGLISH: std::sync::LazyLock<std::collections::BTreeSet<String>> =
        std::sync::LazyLock::new(|| {
            inference_words(NON_ENGLISH_INFERENCE_CUES)
                .into_iter()
                .collect()
        });
    if language.is_some_and(|language| !language.trim().is_empty()) {
        return language;
    }
    let lower = text.trim_start().to_lowercase();
    let leading_um_filler = ["um", "umm"].iter().any(|filler| {
        lower
            .strip_prefix(filler)
            .is_some_and(|rest| rest.trim_start().starts_with(','))
    });
    let tokens = inference_words(text);
    let skip_first_um = leading_um_filler
        && tokens
            .first()
            .is_some_and(|word| matches!(word.as_str(), "um" | "umm"));
    let words: std::collections::BTreeSet<String> = tokens
        .into_iter()
        .enumerate()
        .filter(|(index, _)| !(*index == 0 && skip_first_um))
        .map(|(_, word)| word)
        .collect();
    let english_only = words
        .iter()
        .filter(|word| STRICT_ENGLISH.contains(*word))
        .count();
    let competing = words.iter().any(|word| NON_ENGLISH.contains(word));
    (english_only >= 2 && !competing).then_some("en")
}

/// Runs the stage for one transcription. Returns the formatted text only when it
/// differs from `text`; `None` means "keep the unformatted text", which is also
/// the answer if anything inside the stage goes wrong.
pub(crate) fn format_for_transcription(
    text: &str,
    transcription: &TranscriptionResult,
    language: Option<&str>,
    stage: FormatStageSettings,
    protected: &[String],
) -> Option<String> {
    let attempt = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        let pauses = if stage.paragraphs {
            pause_hints_for_transcription(text, transcription)
        } else {
            Vec::new()
        };
        let opts = FormatOptions {
            language: inferred_english_language(text, language).unwrap_or(""),
            paragraphs: stage.paragraphs,
            remove_fillers: stage.remove_fillers,
            editing_commands: stage.editing_commands,
            spoken_punctuation: stage.spoken_punctuation,
            engine_casing_native: engine_has_native_casing(&transcription.engine),
            audio_duration_ms: audio_duration_ms(transcription),
            protected_terms: protected,
        };
        match format_transcript(text, &pauses, &opts) {
            Cow::Borrowed(_) => None,
            Cow::Owned(formatted) => Some(formatted),
        }
    }));
    attempt.unwrap_or(None)
}

/// Formats `text`. Returns the input unchanged ([`Cow::Borrowed`]) when no rule applies.
pub fn format_transcript<'a>(
    text: &'a str,
    pauses: &[PauseHint],
    opts: &FormatOptions<'_>,
) -> Cow<'a, str> {
    if text.trim().is_empty() {
        return Cow::Borrowed(text);
    }

    let inline_result = if opts.editing_commands {
        let res = transcript_text::apply_inline_edits_with_options(
            text,
            transcript_text::InlineEditOptions {
                apply_line_breaks: !opts.spoken_punctuation,
            },
        );
        res.changed().then_some(res)
    } else {
        None
    };
    let working = inline_result
        .as_ref()
        .map(|res| res.text.as_str())
        .unwrap_or(text);
    let inline_changed = inline_result.is_some();
    if working.trim().is_empty() {
        return if inline_changed {
            Cow::Owned(String::new())
        } else {
            Cow::Borrowed(text)
        };
    }

    // Paragraph breaks from pauses only apply to engine text without its own breaks
    // and whose word offsets still match the transcription.
    let single_line = !working.contains('\n');
    let active_pauses = if inline_changed { &[] } else { pauses };
    let mut out = String::with_capacity(working.len() + 8);
    let mut at_sentence_start = true;
    let mut code_fence = None;
    for (index, line) in working.split('\n').enumerate() {
        if index > 0 {
            out.push('\n');
        }
        // CommonMark allows at most three leading spaces, not indented code.
        // Do not trim tabs: each counts as four spaces and cannot precede a fence.
        let fence = line.trim_start_matches(' ');
        let fence_indent = line.len() - fence.len();
        let delimiter = fence.as_bytes().first().copied().unwrap_or_default();
        let length = if fence_indent <= 3 && matches!(delimiter, b'`' | b'~') {
            fence.bytes().take_while(|&byte| byte == delimiter).count()
        } else {
            0
        };
        // CommonMark forbids backticks in a backtick fence's info string:
        // a leading inline span such as ```echo``` is prose, not a fence.
        let opens_fence = length >= 3 && (delimiter != b'`' || !fence[length..].contains('`'));
        if code_fence.is_some() || opens_fence {
            // Do this before spacing normalization: even prose-looking code is literal.
            out.push_str(line);
            match code_fence {
                Some((opening_delimiter, opening_length))
                    if delimiter == opening_delimiter
                        && length >= opening_length
                        && fence[length..].trim().is_empty() =>
                {
                    code_fence = None;
                }
                None => code_fence = Some((delimiter, length)),
                _ => {}
            }
            at_sentence_start = false;
            continue;
        }
        let normalized =
            transcript_text::normalize_transcript_spacing_for_language(line, Some(opts.language));
        let hints = if single_line { active_pauses } else { &[] };
        let (formatted, next_at_start) = format_line(&normalized, at_sentence_start, hints, opts);
        out.push_str(&formatted);
        at_sentence_start = next_at_start;
    }

    // Never turn a take into nothing via filler stripping (a lone "um" stays as spoken),
    // unless an explicit inline edit removed all spoken content.
    if (!inline_changed && out.trim().is_empty()) || out == text {
        return Cow::Borrowed(text);
    }
    Cow::Owned(out)
}

#[cfg(test)]
mod test_support {
    pub(super) use super::format_rules::{capitalize_tokens, ends_sentence, tokenize};
    use super::*;
    use crate::transcription::{TranscriptionJob, TranscriptionSource, TranscriptionTask};

    pub(super) fn en() -> FormatOptions<'static> {
        FormatOptions {
            language: "en",
            ..FormatOptions::default()
        }
    }

    pub(super) fn fillers() -> FormatOptions<'static> {
        FormatOptions {
            language: "en",
            remove_fillers: true,
            engine_casing_native: true,
            ..FormatOptions::default()
        }
    }

    pub(super) fn fmt(text: &str, opts: &FormatOptions<'_>) -> String {
        format_transcript(text, &[], opts).into_owned()
    }

    pub(super) fn words(n: usize, ending: &str) -> String {
        let mut parts: Vec<String> = (0..n)
            .map(|i| format!("word{}", (b'a' + (i % 26) as u8) as char))
            .collect();
        if let Some(last) = parts.last_mut() {
            last.push_str(ending);
        }
        parts.join(" ")
    }

    pub(super) fn para_opts() -> FormatOptions<'static> {
        FormatOptions {
            language: "en",
            paragraphs: true,
            engine_casing_native: true,
            ..FormatOptions::default()
        }
    }

    pub(super) fn transcription(text: &str) -> TranscriptionResult {
        let job = TranscriptionJob {
            source: TranscriptionSource::DesktopRecording,
            engine: "whisper".to_string(),
            model: "base".to_string(),
            spoken_language: Some("en".to_string()),
            task: TranscriptionTask::Transcribe,
        };
        TranscriptionResult::new(&job, text.to_string())
    }

    pub(super) fn segment(text: &str, start_ms: u64, end_ms: u64) -> TranscriptionSegment {
        TranscriptionSegment {
            text: text.to_string(),
            start_ms: Some(start_ms),
            end_ms: Some(end_ms),
            speaker_id: None,
        }
    }
}

#[cfg(test)]
#[path = "format_tests_casing.rs"]
mod casing;

#[cfg(test)]
#[path = "format_tests_fillers.rs"]
mod fillers;

#[cfg(test)]
#[path = "format_tests_stutters.rs"]
mod stutters;

#[cfg(test)]
#[path = "format_tests_paragraphs.rs"]
mod paragraphs;

#[cfg(test)]
#[path = "format_tests_pipeline.rs"]
mod pipeline;
