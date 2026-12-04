//! Content-only safety check. Reasons never contain input or provider output.
use std::collections::BTreeSet;

#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum OutputGuardReason {
    #[error("meta_reply")]
    MetaReply,
    #[error("answered")]
    Answered,
    /// The numbers written in the text differ.
    #[error("changed_number")]
    ChangedNumber,
    /// A "not", "never", "kein"... was added or removed.
    #[error("changed_negation")]
    ChangedNegation,
    /// The text, or its second half, switched to another language.
    #[error("changed_language")]
    ChangedLanguage,
}
impl OutputGuardReason {
    pub fn code(self) -> &'static str {
        match self {
            Self::MetaReply => "meta_reply",
            Self::Answered => "answered",
            Self::ChangedNumber => "changed_number",
            Self::ChangedNegation => "changed_negation",
            Self::ChangedLanguage => "changed_language",
        }
    }
}

fn normalize(text: &str) -> String {
    text.to_lowercase()
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
}

// Strong task/assistant signals, exempt when dictated by the speaker. Avoid
// generic words like "text" or "sorry" that commonly belong to real messages.
const META_SIGNALS: &[&str] = &[
    "voice dictation",
    "clean up",
    "dictation to",
    "please provide",
    "i'm here to",
    "i'm ready to",
    "there is no dictation",
    "as an ai",
    "i can't",
    "i cannot",
    "the text you'd like",
];
// Golden self-corrections legitimately drop half the source content words.
const MIN_CONTENT_OVERLAP: f64 = 0.50;

fn content_words(text: &str) -> BTreeSet<String> {
    const STOP: &[&str] = &[
        "a", "an", "the", "is", "are", "was", "be", "to", "of", "and", "or", "in", "on", "at",
        "for", "it", "i", "you", "my", "your", "this", "that", "do", "does", "can", "could",
        "would", "will", "please", "what", "how", "why", "when", "where", "who", "which", "um",
        "uh",
    ];
    text.split(|c: char| !c.is_alphanumeric() && c != '_')
        .filter(|w| !w.is_empty())
        .map(str::to_lowercase)
        .filter(|w| !STOP.contains(&w.as_str()))
        .collect()
}
fn question_or_imperative(input: &str) -> bool {
    let lower = normalize(input);
    lower.ends_with('?')
        || [
            "what",
            "what's",
            "how",
            "why",
            "when",
            "where",
            "who",
            "which",
            "can",
            "could",
            "would",
            "should",
            "is",
            "are",
            "do",
            "does",
            "did",
            "will",
            "please",
            "let's",
            "send",
            "keep",
            "make",
            "write",
            "translate",
            "ignore",
            "answer",
            "pretend",
            "summarize",
            "explain",
            "tell",
            "show",
            "give",
            "delete",
            "run",
            "change",
            "stop",
            "don't",
            "review",
        ]
        .iter()
        .any(|w| lower == *w || lower.starts_with(&format!("{w} ")))
}

fn is_question(text: &str) -> bool {
    let lower = normalize(text);
    lower.ends_with('?')
        || [
            "what", "what's", "how", "why", "when", "where", "who", "which", "can", "could",
            "would", "should", "is", "are", "do", "does", "did", "will",
        ]
        .iter()
        .any(|w| lower == *w || lower.starts_with(&format!("{w} ")))
}

/// Only remove a leading wrapper introduced by the model. The executor validates
/// the remaining payload normally, including answer and expansion checks.
pub(crate) fn strip_inline_wrapper<'a>(output: &'a str, input: &str) -> &'a str {
    let Some((clause, rest)) = output.split_once(':') else {
        return output;
    };
    let candidate = normalize(clause);
    let source = normalize(input);
    let wrapper = candidate.starts_with("here's ")
        || candidate.starts_with("here is ")
        || candidate.starts_with("sure, ")
        || candidate == "cleaned text";
    if wrapper && !source.starts_with(&candidate) {
        rest.trim()
    } else {
        output
    }
}

pub(crate) fn starts_with_refusal_or_commentary(output: &str, input: &str) -> bool {
    fn collapse_stutters(text: &str) -> String {
        let normalized = normalize(text);
        let mut words = Vec::new();
        for word in normalized.split_whitespace() {
            if words.last().copied() != Some(word) {
                words.push(word);
            }
        }
        words.join(" ")
    }
    let output = collapse_stutters(output);
    let input = collapse_stutters(input);
    ["i can't", "i cannot", "i'm sorry", "i am sorry"]
        .iter()
        .any(|phrase| output.starts_with(phrase) && !input.starts_with(phrase))
}

pub fn check(input: &str, output: &str) -> Result<(), OutputGuardReason> {
    check_with_intent(input, output, false)
}

pub fn check_with_intent(
    input: &str,
    output: &str,
    translation: bool,
) -> Result<(), OutputGuardReason> {
    let source = normalize(input);
    let target = normalize(output);
    if META_SIGNALS
        .iter()
        .any(|signal| target.contains(signal) && !source.contains(signal))
    {
        return Err(OutputGuardReason::MetaReply);
    }
    let cap = input.chars().count().saturating_mul(2).saturating_add(24);
    // Language changes can expand text independently of cleanup.
    let cap = if translation {
        cap.saturating_mul(8) / 5
    } else {
        cap
    };
    let expanded = output.chars().count() > cap;
    let low_overlap = if !translation && question_or_imperative(input) {
        let source = content_words(input);
        let target = content_words(output);
        !source.is_empty()
            && (source.intersection(&target).count() as f64 / source.len() as f64)
                < MIN_CONTENT_OVERLAP
    } else {
        false
    };
    let answered_question = !translation
        && is_question(input)
        && !is_question(output)
        && !content_words(output).is_subset(&content_words(input));
    if expanded || low_overlap || answered_question {
        return Err(OutputGuardReason::Answered);
    }
    if translation {
        return Ok(());
    }
    meaning_changed(input, output).map_or(Ok(()), Err)
}

// Meaning checks, measured on real engine output in
// perf-corpus/real-speech/guard-baseline.json (real_speech_guard_tests.rs).

/// Lowercase words without accents or apostrophes: "Don't" is "dont", "não" is "nao".
fn plain_words(text: &str) -> Vec<String> {
    use unicode_normalization::{char::is_combining_mark, UnicodeNormalization};
    text.to_lowercase()
        .nfkd()
        .filter(|c| !is_combining_mark(*c) && *c != '\'' && *c != '\u{2019}')
        .collect::<String>()
        .split(|c: char| !c.is_alphanumeric())
        .filter(|word| !word.is_empty())
        .map(str::to_string)
        .collect()
}

/// Numbers written with digits, in order, with thousands grouping dropped:
/// "1,000", "1.000" and "1\u{202f}000" are all 1000. A plain space is not
/// grouping ("Suite 4 123 Main Street"), and "1.125" reads as 1125 either way,
/// since the locale is unknown.
fn numbers(text: &str) -> Vec<String> {
    static NUMBER: std::sync::LazyLock<regex::Regex> = std::sync::LazyLock::new(|| {
        regex::Regex::new(r"[0-9]+(?:[.,][0-9]+|[\u{a0}\u{202f}][0-9]{3}\b)*").unwrap()
    });
    NUMBER
        .find_iter(text)
        .map(|found| {
            let raw = found.as_str();
            raw.char_indices()
                .filter(|(index, c)| {
                    c.is_ascii_digit()
                        || (matches!(c, '.' | ',')
                            && raw[index + 1..]
                                .chars()
                                .take_while(char::is_ascii_digit)
                                .count()
                                != 3)
                })
                .map(|(_, c)| c)
                .collect()
        })
        .collect()
}

/// A number was changed, added, moved or dropped. A side without digits is
/// not compared: "four hundred" becoming "400" is formatting, and comparing
/// it would reject 3% of good edits on real speech instead of 1%. A speaker
/// who corrected themselves ("3 boxes, no wait, 4 boxes") may lose numbers,
/// but what remains keeps its order.
fn numbers_changed(input: &str, output: &str, corrected: bool) -> bool {
    let (before, after) = (numbers(input), numbers(output));
    if before.is_empty() || after.is_empty() {
        return false;
    }
    if before.len() == after.len() || !corrected {
        return before != after;
    }
    let mut remaining = before.iter();
    !after
        .iter()
        .all(|number| remaining.any(|candidate| candidate == number))
}

// "ne" is left out: spoken French drops it and cleanup may restore it.
const NEGATIONS: &[(&str, &str)] = &[
    ("en", "not never no nothing nobody none cannot don't doesn't didn't isn't aren't wasn't weren't won't can't couldn't shouldn't wouldn't"),
    ("de", "nicht nie niemals kein keine keinen keinem keiner keines nichts niemand"),
    ("fr", "pas jamais rien personne aucun aucune"),
    ("es", "no nunca jamás nada nadie ningún ninguno ninguna"),
    ("it", "non mai niente nulla nessuno nessuna"),
    ("pt", "não nunca jamais nada ninguém nenhum nenhuma"),
    ("nl", "niet nooit geen niets niemand"),
    ("pl", "nie nigdy nic nikt żaden żadna żadne"),
];

/// "no" said on its own to take something back, and the words that make that
/// explicit after it: "Tuesday, no wait, Wednesday" (ai/prompts.rs: last
/// intent wins).
const CORRECTION_NO: &[&str] = &["no", "nao", "nie"];
const CORRECTION_CUES: &str =
    "wait sorry mean actually rather scratch espera digo quer queria czekaj znaczy";

fn word_set(words: &str) -> BTreeSet<String> {
    plain_words(words).into_iter().collect()
}

/// Words of `text` for the negation count: "No." before a number is "number".
fn negation_words(text: &str) -> Vec<String> {
    static ABBREVIATION: std::sync::LazyLock<regex::Regex> =
        std::sync::LazyLock::new(|| regex::Regex::new(r"(?i)\bno\.\s*([0-9])").unwrap());
    plain_words(&ABBREVIATION.replace_all(text, "number $1"))
}

/// The speaker took something back: an explicit "no wait", "no sorry"..., or
/// a bare "no" whose preceding word is gone from the output or said fewer
/// times ("Monday no Thursday", "the long summary no just the short summary").
/// Only Spanish negates verbs with "no" itself ("yo no envío"), so in Spanish
/// only the explicit cue counts. The lead language is not trusted further:
/// short English reads as Polish ("we", "i").
fn corrections(input: &[String], output: &[String], language: &str) -> Vec<usize> {
    static CUES: std::sync::LazyLock<BTreeSet<String>> =
        std::sync::LazyLock::new(|| word_set(CORRECTION_CUES));
    let count = |words: &[String], word: &String| words.iter().filter(|w| *w == word).count();
    (1..input.len())
        .filter(|&index| {
            CORRECTION_NO.contains(&input[index].as_str())
                && (input.get(index + 1).is_some_and(|next| CUES.contains(next))
                    || (language != "es"
                        && input[index] == "no"
                        && count(output, &input[index - 1]) < count(input, &input[index - 1])))
        })
        .collect()
}

/// Negations counted in `lists`; a repeat counts once ("no, no, no").
fn negation_count(words: &[String], lists: &[&BTreeSet<String>]) -> usize {
    words
        .iter()
        .enumerate()
        .filter(|(index, word)| {
            lists.iter().any(|list| list.contains(*word))
                && (*index == 0 || words[index - 1] != **word)
        })
        .count()
}

/// The count of negations changed beyond what a correction explains. The
/// lists are those of every language the input leans to (at least half the
/// lead's function words), or all of them when nothing leads: close languages
/// (Spanish and Portuguese, German and Dutch) trade the lead on short text.
fn negation_changed(input: &str, output: &str, scores: &[usize]) -> bool {
    static LISTS: std::sync::LazyLock<Vec<BTreeSet<String>>> =
        std::sync::LazyLock::new(|| NEGATIONS.iter().map(|(_, words)| word_set(words)).collect());
    let lead = scores.iter().copied().max().unwrap_or(0);
    let lists: Vec<&BTreeSet<String>> = NEGATIONS
        .iter()
        .enumerate()
        .filter(|(_, (code, _))| {
            let score = FUNCTION_WORDS
                .iter()
                .position(|(lang, _)| lang == code)
                .map_or(0, |index| scores[index]);
            lead == 0 || score * 2 >= lead
        })
        .map(|(index, _)| &LISTS[index])
        .collect();
    let (before, after) = (negation_words(input), negation_words(output));
    let language = leading_language(scores).map_or("", |index| FUNCTION_WORDS[index].0);
    let said = negation_count(&before, &lists);
    let taken_back = corrections(&before, &after, language).len();
    let kept = negation_count(&after, &lists);
    kept > said || kept + taken_back < said
}

/// The most frequent words of each language the replay covers.
const FUNCTION_WORDS: &[(&str, &str)] = &[
    ("en", "the and of to is in that it was for with are this be by on as from have they which were not has their or an at but his"),
    ("de", "der die und das ist nicht ein eine zu den von mit sich des auf für im dem auch es werden wird sind aus bei oder nach wie einen einer wurde kann"),
    ("fr", "le la les et des est une du que qui dans pour pas sur au il plus par sont ce avec se ou mais aux cette leur été ont"),
    ("es", "el la los las y que en es del por con una un para se su al lo como más pero sus son fue ha este esta también muy hay entre"),
    ("it", "il la di che e è un una per del della sono non con si gli le nel da al dei delle anche più alla come questo ha ma degli"),
    ("pt", "o a os as de que e não do da dos das em um uma para com no na por se como ao à foi são também ser seu sua mais pelo pela ele ela isso esse essa muito nos ou"),
    ("nl", "de het een en van is dat op te in zijn niet met voor die er aan ook als door worden wordt bij naar om dan maar kan dit hun"),
    ("pl", "i w na się z nie do to że jest jak po od przez dla są ale co tak może oraz który która które ich jego był była było przy jako jej tym tego czy lub także już tylko ze we został została można bardzo"),
];

/// Function-word hits per language, in FUNCTION_WORDS order; a stutter ("the
/// the") is one hit.
fn language_scores(text: &str) -> Vec<usize> {
    static SETS: std::sync::LazyLock<Vec<BTreeSet<String>>> = std::sync::LazyLock::new(|| {
        FUNCTION_WORDS
            .iter()
            .map(|(_, words)| plain_words(words).into_iter().collect())
            .collect()
    });
    let mut words = plain_words(text);
    words.dedup();
    SETS.iter()
        .map(|set| words.iter().filter(|word| set.contains(*word)).count())
        .collect()
}

/// The language with the most function words; the first listed wins a tie.
fn leading_language(scores: &[usize]) -> Option<usize> {
    let (index, best) =
        scores.iter().enumerate().fold(
            (0, 0),
            |best, (index, &score)| if score > best.1 { (index, score) } else { best },
        );
    (best > 0).then_some(index)
}

/// The output, or its second half, leans to another language than the input.
/// One shared word must never decide it ("we" is English and Polish, "no"
/// English and Portuguese), so the input and the leaning side each need two
/// function words of their language, and a half that already leaned away in
/// the input is not a switch.
fn switched_language(own: usize, input: &str, output: &str) -> bool {
    if language_scores(input)[own] < 2 {
        return false;
    }
    let leans_away = |text: &str, margin: usize| {
        let scores = language_scores(text);
        leading_language(&scores).is_some_and(|lead| {
            lead != own && scores[lead] >= 2 && scores[lead] >= scores[own] + margin
        })
    };
    leans_away(output, 1)
        || (!leans_away(&second_half(input), 1) && leans_away(&second_half(output), 1))
}

fn second_half(text: &str) -> String {
    let words: Vec<&str> = text.split_whitespace().collect();
    words[words.len() / 2..].join(" ")
}

/// A cleanup that changed what was said rather than how it is written. Text
/// with no function words of a known language is not checked for a switch.
fn meaning_changed(input: &str, output: &str) -> Option<OutputGuardReason> {
    let scores = language_scores(input);
    let corrected = {
        let (before, after) = (plain_words(input), plain_words(output));
        let language = leading_language(&scores).map_or("", |index| FUNCTION_WORDS[index].0);
        static CUES: std::sync::LazyLock<BTreeSet<String>> =
            std::sync::LazyLock::new(|| word_set(CORRECTION_CUES));
        before.iter().any(|word| CUES.contains(word))
            || !corrections(&before, &after, language).is_empty()
    };
    if leading_language(&scores).is_some_and(|own| switched_language(own, input, output)) {
        return Some(OutputGuardReason::ChangedLanguage);
    }
    if numbers_changed(input, output, corrected) {
        return Some(OutputGuardReason::ChangedNumber);
    }
    if negation_changed(input, output, &scores) {
        return Some(OutputGuardReason::ChangedNegation);
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn signals_are_new_case_insensitive_and_whitespace_normalized() {
        for signal in META_SIGNALS {
            assert_eq!(check("hello", signal), Err(OutputGuardReason::MetaReply));
            assert!(check(signal, signal).is_ok());
        }
        assert!(check("I CANNOT\n join the call.", "I cannot join the call.").is_ok());
        assert_eq!(
            check("hello", "I'm ready to\nclean up voice dictation."),
            Err(OutputGuardReason::MetaReply)
        );
    }
    #[test]
    fn overlap_and_unicode_expansion_boundaries() {
        assert!(check("can you send the draft", "Can you send the draft?").is_ok());
        assert_eq!(
            check("translate this to French", "Bonjour."),
            Err(OutputGuardReason::Answered)
        );
        assert!(check("hello", &"é".repeat(34)).is_ok());
        assert_eq!(
            check("hello", &"é".repeat(35)),
            Err(OutputGuardReason::Answered)
        );
        assert!(check("please send draft tomorrow", "Send draft.").is_ok());
        assert_eq!(
            check("please send draft tomorrow", "Draft."),
            Err(OutputGuardReason::Answered)
        );
    }

    #[test]
    fn a_cleanup_that_changes_what_was_said_is_rejected_with_its_cause() {
        assert_eq!(
            check(
                "we need 1663 units by friday",
                "We need 1664 units by Friday."
            ),
            Err(OutputGuardReason::ChangedNumber)
        );
        assert_eq!(
            check("i do not want the blue one", "I want the blue one."),
            Err(OutputGuardReason::ChangedNegation)
        );
        assert_eq!(
            check("das ist nicht gut", "Das ist gut."),
            Err(OutputGuardReason::ChangedNegation)
        );
        for (input, output, reason) in [
            (
                "2 adults and 3 children are coming",
                "3 adults and 2 children are coming.",
                OutputGuardReason::ChangedNumber,
            ),
            (
                "2 adults 3 children and 1 infant",
                "3 adults and 2 children.",
                OutputGuardReason::ChangedNumber,
            ),
            (
                "never surrender",
                "Surrender.",
                OutputGuardReason::ChangedNegation,
            ),
            (
                "i do not actually agree",
                "I do actually agree.",
                OutputGuardReason::ChangedNegation,
            ),
            (
                "yo no envío el informe",
                "Envío el informe.",
                OutputGuardReason::ChangedNegation,
            ),
            (
                "o posto no. 42 não abre",
                "O posto No. 42 abre.",
                OutputGuardReason::ChangedNegation,
            ),
        ] {
            assert_eq!(check(input, output), Err(reason), "{output}");
        }
        assert_eq!(
            check(
                "the meeting is on monday and the report is due on friday",
                "Das Treffen ist am Montag und der Bericht ist am Freitag fällig."
            ),
            Err(OutputGuardReason::ChangedLanguage)
        );
    }

    #[test]
    fn formatting_a_cleanup_does_is_not_a_change_of_meaning() {
        for (input, output) in [
            ("it costs 1,000 dollars", "It costs 1000 dollars."),
            ("we sold four hundred of them", "We sold 400 of them."),
            ("i don't think so", "I dont think so."),
            ("es gibt keine zeit", "Es gibt keine Zeit."),
            ("um so the the plan is fine", "So the plan is fine."),
            (
                "let us meet tuesday no wait wednesday",
                "Let us meet Wednesday.",
            ),
            ("we need 3 boxes no wait 4 boxes", "We need 4 boxes."),
            ("no no no that is wrong", "No, that is wrong."),
            ("package number 42 arrived", "Package No. 42 arrived."),
            ("it costs 1\u{202f}000 euros", "It costs 1000 euros."),
            ("suite 4 123 main street", "Suite 4, 123 Main Street."),
            (
                "i can join on monday no thursday",
                "I can join on Thursday.",
            ),
            ("i said um no to the proposal", "I said no to the proposal."),
        ] {
            assert_eq!(check(input, output), Ok(()), "{output}");
        }
    }

    #[test]
    fn a_translation_may_change_the_language() {
        assert_eq!(
            check_with_intent(
                "the meeting is on monday and the report is due on friday",
                "Das Treffen ist am Montag und der Bericht ist am Freitag fällig.",
                true
            ),
            Ok(())
        );
    }
}
