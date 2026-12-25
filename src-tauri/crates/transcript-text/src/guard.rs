//! Content-only safety check. Reasons never contain input or provider output.
use std::collections::BTreeSet;

use language::{
    language_of, language_scores, leading_language, leans_to, plain_words, short_text_hint,
    switched_language, FUNCTION_WORDS,
};

mod clean_contract;
mod indic;
mod language;
mod protected_content;
pub use clean_contract::Projection as CleanProjection;
pub use indic::{check_indic, check_transliterated};

/// Distinct function-word hits per supported European language, in no
/// particular order. This is a content-analysis primitive only; callers must
/// never log the input or resulting text.
pub fn distinct_function_word_scores(text: &str) -> Vec<(&'static str, usize)> {
    distinct_scores(text)
}

/// Distinct function-word hits with URLs, addresses, paths, and technical
/// identifiers removed, and common English-overlapping words excluded from
/// non-English routing scores so ordinary English prose ("I want to do
/// refactoring", "No, do a quick fix") never falsely triggers a Polish,
/// Portuguese, or Dutch reroute.
pub fn distinct_function_word_scores_for_routing(text: &str) -> Vec<(&'static str, usize)> {
    const ENGLISH_OVERLAP_STOPWORDS: &[&str] = &["a", "as", "do", "i", "no", "to"];
    let prose = text
        .split_whitespace()
        .filter(|token| !is_technical_token(token))
        .collect::<Vec<_>>()
        .join(" ");
    static SETS: std::sync::LazyLock<Vec<BTreeSet<String>>> = std::sync::LazyLock::new(|| {
        FUNCTION_WORDS
            .iter()
            .map(|(code, list)| {
                let mut set: BTreeSet<String> = plain_words(list).into_iter().collect();
                if *code != "en" {
                    for overlap in ENGLISH_OVERLAP_STOPWORDS {
                        set.remove(*overlap);
                    }
                }
                set
            })
            .collect()
    });
    let words: BTreeSet<String> = plain_words(&prose).into_iter().collect();
    FUNCTION_WORDS
        .iter()
        .zip(SETS.iter())
        .map(|((code, _), function_words)| {
            (
                *code,
                words
                    .iter()
                    .filter(|word| function_words.contains(*word))
                    .count(),
            )
        })
        .collect()
}

fn is_technical_token(token: &str) -> bool {
    let lower = token.to_lowercase();
    if lower.starts_with("http://") || lower.starts_with("https://") || lower.starts_with("www.") {
        return true;
    }
    if lower.contains('@') || lower.contains('_') || lower.contains('/') || lower.contains('\\') {
        return true;
    }
    let core = lower.trim_matches(|c: char| !(c.is_alphanumeric() || c == '.'));
    core.chars().any(char::is_alphanumeric)
        && core.split('.').filter(|part| !part.is_empty()).count() >= 2
}

fn distinct_scores(text: &str) -> Vec<(&'static str, usize)> {
    static SETS: std::sync::LazyLock<Vec<BTreeSet<String>>> = std::sync::LazyLock::new(|| {
        FUNCTION_WORDS
            .iter()
            .map(|(_, list)| plain_words(list).into_iter().collect())
            .collect()
    });
    let words: BTreeSet<String> = plain_words(text).into_iter().collect();
    FUNCTION_WORDS
        .iter()
        .zip(SETS.iter())
        .map(|((code, _), function_words)| {
            (
                *code,
                words
                    .iter()
                    .filter(|word| function_words.contains(*word))
                    .count(),
            )
        })
        .collect()
}

pub fn project_clean_dictation(
    input: &str,
    reply: &str,
) -> Result<CleanProjection, OutputGuardReason> {
    project_clean_dictation_with_terms(input, reply, &[])
}

pub fn project_clean_dictation_with_terms(
    input: &str,
    reply: &str,
    protected_terms: &[String],
) -> Result<CleanProjection, OutputGuardReason> {
    if input == reply {
        return Ok(CleanProjection {
            text: input.to_owned(),
            kept: 0,
            reverted: 0,
        });
    }
    if reply.chars().count() > input.chars().count().saturating_mul(2).saturating_add(24) {
        return Err(OutputGuardReason::Answered);
    }
    let scores = language_scores(input);
    let language = language_of(input, &scores);
    let projection =
        clean_contract::project(input, reply, language, protected_terms).ok_or_else(|| {
            check_clean_dictation(input, reply)
                .err()
                .unwrap_or(OutputGuardReason::ChangedContent)
        })?;
    check_clean_dictation(input, &projection.text)?;
    Ok(projection)
}

pub fn check_clean_dictation(input: &str, output: &str) -> Result<(), OutputGuardReason> {
    if input == output {
        return Ok(());
    }
    if output.chars().count() > input.chars().count().saturating_mul(2).saturating_add(24) {
        return Err(OutputGuardReason::Answered);
    }
    let scores = language_scores(input);
    let language = language_of(input, &scores);
    if clean_contract::preserves_words(input, output, language) {
        structure_changed(input, output, Author::BuiltIn).map_or(Ok(()), Err)?;
    } else {
        Err(check(input, output, Author::BuiltIn)
            .err()
            .unwrap_or(OutputGuardReason::ChangedContent))?;
    }
    check_protected_content(input, output, protected_content_language(input, &scores))
}

fn check_protected_content(
    input: &str,
    output: &str,
    language: &str,
) -> Result<(), OutputGuardReason> {
    protected_content::check(input, output, language)
}

pub fn check_local(input: &str, output: &str) -> Result<(), OutputGuardReason> {
    check(input, output, Author::BuiltIn)?;
    if input == output {
        return Ok(());
    }
    let scores = language_scores(input);
    check_protected_content(input, output, protected_content_language(input, &scores))
}

fn protected_content_language(input: &str, scores: &[usize]) -> &'static str {
    if scores.iter().copied().max().unwrap_or_default() < 2 {
        short_text_hint(input, scores).unwrap_or("")
    } else {
        language_of(input, scores)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OutputGuardReason {
    MetaReply,
    Answered,
    /// The numbers written in the text differ.
    ChangedNumber,
    /// A "not", "never", "kein"... was added or removed.
    ChangedNegation,
    /// The text, or its second half, switched to another language.
    ChangedLanguage,
    /// A word that was said is gone, or a word nobody said was added.
    ChangedContent,
    /// A sentence end the speaker made moved or went away, or Polish put one
    /// inside a long unpunctuated stretch.
    ChangedSentences,
    /// The text has a long stretch without a sentence end, so it was not sent
    /// to Polish (`long_unpunctuated`).
    LongUnpunctuated,
}
impl OutputGuardReason {
    pub fn code(self) -> &'static str {
        match self {
            Self::MetaReply => "meta_reply",
            Self::Answered => "answered",
            Self::ChangedNumber => "changed_number",
            Self::ChangedNegation => "changed_negation",
            Self::ChangedLanguage => "changed_language",
            Self::ChangedContent => "changed_content",
            Self::ChangedSentences => "changed_sentences",
            Self::LongUnpunctuated => "long_unpunctuated",
        }
    }
}

impl std::fmt::Display for OutputGuardReason {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.code())
    }
}

impl std::error::Error for OutputGuardReason {}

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

/// Dictation often quotes or asks something and then keeps talking. Only a
/// standalone question can be "answered" by Polish; in a multi-sentence take
/// the question is part of the speaker's text, not a prompt to the model.
fn multi_sentence_dictation(text: &str) -> bool {
    let chars: Vec<char> = text.chars().collect();
    let mut sentence_end = false;
    for (index, ch) in chars.iter().copied().enumerate() {
        let decimal_point = ch == '.'
            && index > 0
            && chars[index - 1].is_ascii_digit()
            && chars.get(index + 1).is_some_and(char::is_ascii_digit);
        if matches!(ch, '.' | '!' | '?' | '…') && !decimal_point {
            sentence_end = true;
        } else if sentence_end && ch.is_alphanumeric() {
            return true;
        } else if !(ch.is_whitespace() || matches!(ch, '\'' | '"' | '”' | '’' | ')' | ']')) {
            sentence_end = false;
        }
    }
    false
}

/// Sentence text in speaker order. `clauses` keeps commas as pauses and only
/// sentence-ending marks (plus the unpunctuated tail) close a sentence here.
fn sentence_slices(text: &str) -> Vec<&str> {
    let mut sentences = Vec::new();
    let mut start = 0;
    let mut cut = 0;
    for (clause, mark) in clauses(text) {
        cut += clause.len();
        if mark == Mark::End {
            let sentence = text[start..cut].trim();
            if !sentence.is_empty() {
                sentences.push(sentence);
            }
            start = cut;
        }
    }
    if start < text.len() {
        let tail = text[start..].trim();
        if !tail.is_empty() {
            sentences.push(tail);
        }
    }
    sentences
}

fn is_word_subsequence(needle: &[String], haystack: &[String]) -> bool {
    let mut at = 0;
    for word in needle {
        let Some(found) = haystack[at..]
            .iter()
            .position(|candidate| candidate == word)
        else {
            return false;
        };
        at += found + 1;
    }
    true
}

/// The grammatical frame that makes a question a question ("can we", not
/// "we can"). Lexical cleanup may drop politeness or filler words, but this
/// frame's order must survive.
fn question_shape_words(sentence: &str) -> Vec<String> {
    const FRAME_WORDS: &[&str] = &[
        "what", "when", "where", "which", "who", "whom", "whose", "why", "how", "can", "could",
        "would", "should", "will", "shall", "may", "might", "must", "do", "does", "did", "is",
        "are", "was", "were", "am", "have", "has", "had", "i", "you", "he", "she", "it", "we",
        "they", "there",
    ];
    let mut shaped = Vec::new();
    for word in content_tokens(sentence) {
        if FRAME_WORDS.contains(&word.as_str()) && shaped.last() != Some(&word) {
            shaped.push(word);
        }
    }
    shaped
}

fn question_shape_preserved(input: &str, output: &str) -> bool {
    let input = question_shape_words(input);
    input.is_empty() || is_word_subsequence(&input, &question_shape_words(output))
}

fn starts_with_answer_cue(sentence: &str) -> Option<String> {
    const ANSWER_CUES: &[&str] = &[
        "yes",
        "yeah",
        "yep",
        "yup",
        "no",
        "nope",
        "absolutely",
        "definitely",
        "certainly",
        "exactly",
        "correct",
        "sure",
        "right",
        "ok",
        "okay",
    ];
    let first = content_tokens(sentence).into_iter().next()?;
    ANSWER_CUES.contains(&first.as_str()).then_some(first)
}

fn inserted_answer_cue(input: &str, output_sentences: &[&str]) -> bool {
    let input_words: BTreeSet<String> = content_tokens(input).into_iter().collect();
    let novel_cue = |sentence: &str, standalone: bool| {
        starts_with_answer_cue(sentence).is_some_and(|cue| {
            (!standalone || content_tokens(sentence).len() <= 5) && !input_words.contains(&cue)
        })
    };
    output_sentences.last().is_some_and(|final_sentence| {
        novel_cue(final_sentence, false)
            || (output_sentences.len() >= 2
                && novel_cue(output_sentences[output_sentences.len() - 2], true))
    })
}

/// In a multi-sentence take an earlier rhetorical question is ordinary text,
/// but a final question is still the speaker's question. Polish may punctuate
/// it; it may not answer it or turn it into declarative wording.
fn final_question_was_answered(input: &str, output: &str) -> bool {
    let input_sentences = sentence_slices(input);
    let Some(input_final) = input_sentences.last().copied() else {
        return false;
    };
    if !is_question(input_final) {
        return false;
    }
    let output_sentences = sentence_slices(output);
    let Some(output_final) = output_sentences.last().copied() else {
        return true;
    };
    !is_question(output_final)
        || !question_shape_preserved(input_final, output_final)
        || inserted_answer_cue(input, &output_sentences)
}

/// Only remove a leading wrapper introduced by the model. The executor validates
/// the remaining payload normally, including answer and expansion checks.
pub fn strip_inline_wrapper<'a>(output: &'a str, input: &str) -> &'a str {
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

pub fn starts_with_refusal_or_commentary(output: &str, input: &str) -> bool {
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

/// Who wrote the output the guard judges. The built-in small model is held to
/// "no sentence end the speaker did not make": every boundary error in
/// VOIC-34's fixture (rounds 2 and 3, and 88 real long takes) is its output.
/// A hosted model may add sentence ends where the speaker left no mark; how
/// well it does that on long unpunctuated takes is unmeasured (MOI-930). It
/// may not turn the speaker's comma, colon, semicolon or list break into a
/// sentence end (VOIC-34 Part R). Every other check applies to both.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Author {
    BuiltIn,
    Hosted,
}

pub fn check(input: &str, output: &str, author: Author) -> Result<(), OutputGuardReason> {
    check_with_terms(input, output, false, "", author)
}

/// As `check`, where the output may be a translation, and where Polish may
/// also write a word of `known_terms` (the user's dictionary, the text around
/// the cursor) in place of a misheard word.
pub fn check_with_terms(
    input: &str,
    output: &str,
    translation: bool,
    known_terms: &str,
    author: Author,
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
    let multi_sentence = multi_sentence_dictation(input);
    let low_overlap = if !translation && !multi_sentence && question_or_imperative(input) {
        let source = content_words(input);
        let target = content_words(output);
        !source.is_empty()
            && (source.intersection(&target).count() as f64 / source.len() as f64)
                < MIN_CONTENT_OVERLAP
    } else {
        false
    };
    let answered_question = !translation
        && ((!multi_sentence
            && is_question(input)
            && !is_question(output)
            && !content_words(output).is_subset(&content_words(input)))
            || (multi_sentence && final_question_was_answered(input, output)));
    if expanded || low_overlap || answered_question {
        return Err(OutputGuardReason::Answered);
    }
    if translation {
        return Ok(());
    }
    meaning_changed(input, output, known_terms, author).map_or(Ok(()), Err)
}

// Meaning checks, measured on real engine output in
// perf-corpus/real-speech/guard-baseline.json (real_speech_guard_tests.rs).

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
            // Compare the unit with its value, ignoring typography (15 %, €10, 10 €).
            let prefix = text[..found.start()]
                .trim_end()
                .chars()
                .next_back()
                .filter(|c| matches!(c, '§' | '€' | '$' | '£' | '¥' | '₹' | '৳' | '₨'));
            let suffix = text[found.end()..]
                .trim_start()
                .chars()
                .next()
                .filter(|c| matches!(c, '%' | '€' | '$' | '£' | '¥' | '₹' | '৳' | '₨'));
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
                .chain(prefix)
                .chain(suffix)
                .collect()
        })
        .collect()
}

/// Spelled-out numbers of each language the replay covers, with the endings
/// that make a compound one ("einundzwanzig", "tweehonderd", "duemila").
/// Ordinal words are left out: "first" and "prima" are everyday words.
/// Words that are also the indefinite article ("un", "ein", "een", "um") are
/// left out, or every sentence would carry a number.
const NUMBER_WORDS: &[(&str, &str, &str)] = &[
    ("en", "zero one two three four five six seven eight nine ten eleven twelve thirteen fourteen fifteen sixteen seventeen eighteen nineteen twenty thirty forty fifty sixty seventy eighty ninety hundred thousand million billion dozen half", ""),
    ("de", "null zwei drei vier fünf sechs sieben acht neun zehn elf zwölf hundert tausend million millionen milliarde milliarden", "zehn zwanzig dreißig vierzig fünfzig sechzig siebzig achtzig neunzig hundert tausend"),
    ("fr", "zéro deux trois quatre cinq six sept huit neuf dix onze douze treize quatorze quinze seize vingt vingts trente quarante cinquante soixante cent cents mille million millions milliard milliards", ""),
    ("es", "cero dos tres cuatro cinco seis siete ocho nueve diez once doce trece catorce quince veinte treinta cuarenta cincuenta sesenta setenta ochenta noventa cien ciento mil millón millones", "cientos cientas"),
    ("it", "zero due tre quattro cinque sei sette otto nove dieci undici dodici tredici quattordici quindici sedici diciassette diciotto diciannove venti trenta quaranta cinquanta sessanta settanta ottanta novanta cento mille mila milione milioni miliardo miliardi", "mila cento"),
    ("pt", "zero dois duas três quatro cinco seis sete oito nove dez onze doze treze catorze quatorze quinze dezesseis dezessete dezoito dezenove vinte trinta quarenta cinquenta sessenta setenta oitenta noventa cem cento mil milhão milhões bilhão", "centos centas"),
    ("nl", "nul twee drie vier vijf zes zeven acht negen tien elf twaalf honderd duizend miljoen miljard", "tien twintig dertig veertig vijftig zestig zeventig tachtig negentig honderd duizend"),
    ("pl", "zero jeden jedna jedno jednego dwa dwie dwóch trzy trzech cztery czterech pięć pięciu sześć sześciu siedem siedmiu osiem ośmiu dziewięć dziewięciu dziesięć dziesięciu sto stu trzysta czterysta pięćset sześćset siedemset osiemset dziewięćset tysiąc tysiące tysięcy milion miliony milionów miliard", "naście nastu dzieści dziestu dziesiąt dziesięciu"),
];

/// Words for the number table: "ß" is "ss", as Swiss German writes it.
fn number_words(text: &str) -> Vec<String> {
    plain_words(text)
        .into_iter()
        .map(|word| word.replace('ß', "ss"))
        .collect()
}

/// Roman numerals of three letters or more ("XIX"; "IV" is also a drip),
/// lowercase.
fn roman_numerals(text: &str) -> std::collections::HashSet<String> {
    static ROMAN: std::sync::LazyLock<regex::Regex> =
        std::sync::LazyLock::new(|| regex::Regex::new(r"\b[IVXLC]{3,}\b").unwrap());
    ROMAN
        .find_iter(text)
        .map(|found| found.as_str().to_lowercase())
        .collect()
}

/// A number written as one word, made only of number words, their endings
/// and the words that join them ("vierzigtausend", "achttienhonderd",
/// "milleottocento"), with the article "ein" or the start of a number word
/// before them ("einundzwanzig", "siebzehn"); not a name that ends like one
/// ("Camila", "Sebastien").
fn compound_number(word: &str, list: &BTreeSet<String>, endings: &[String]) -> bool {
    let whole = |part: &str| list.contains(part) || endings.iter().any(|ending| ending == part);
    if !list
        .iter()
        .chain(endings)
        .any(|piece| word.ends_with(piece.as_str()))
    {
        return false;
    }
    let joiner = |part: &str| ["und", "en", "y", "e"].contains(&part);
    let start_of = |part: &str| {
        ["ein", "een"].contains(&part)
            || (part.chars().count() >= 4 && list.iter().any(|number| number.starts_with(part)))
    };
    let cuts: Vec<usize> = word
        .char_indices()
        .map(|(index, _)| index)
        .chain([word.len()])
        .collect();
    // closed[i]: word[..i] is whole pieces; opened[i]: it ends in a joiner or
    // in the start of a number word, which a whole piece must follow.
    let (mut closed, mut opened) = (vec![false; cuts.len()], vec![false; cuts.len()]);
    closed[0] = true;
    for end in 1..cuts.len() {
        for start in 0..end {
            let part = &word[cuts[start]..cuts[end]];
            closed[end] |= (closed[start] || opened[start]) && whole(part);
            opened[end] |= (start > 0 && (closed[start] || opened[start]) && joiner(part))
                || (closed[start] && start_of(part));
        }
    }
    closed[cuts.len() - 1]
}

/// The text says a number in words, in a language `leans` accepts, or in
/// Roman numerals.
fn has_number_word(text: &str, leans: impl Fn(&str) -> bool) -> bool {
    static LISTS: std::sync::LazyLock<Vec<(BTreeSet<String>, Vec<String>)>> =
        std::sync::LazyLock::new(|| {
            NUMBER_WORDS
                .iter()
                .map(|(_, words, endings)| {
                    (
                        number_words(words).into_iter().collect(),
                        number_words(endings),
                    )
                })
                .collect()
        });
    let words = number_words(text);
    !roman_numerals(text).is_empty()
        || NUMBER_WORDS
            .iter()
            .zip(LISTS.iter())
            .filter(|((code, _, _), _)| leans(code))
            .any(|(_, (list, endings))| {
                words
                    .iter()
                    .any(|word| list.contains(word) || compound_number(word, list, endings))
            })
}

/// A number was changed, added, moved or dropped. Digits becoming words
/// ("400" to "four hundred") is formatting, so an output that still has
/// digits is compared on them, and one with words for numbers is not
/// compared; an output with neither lost every number, unless the speaker
/// took something back ("call 911 no wait call me") or the numbers were only
/// line markers or ordinals ("1st" becoming "first"). Its number words are read in every language when the input
/// has fewer than two function words: a missed word costs a false rejection.
/// A speaker who corrected themselves ("3 boxes, wait, 4 boxes") may lose
/// numbers, but what remains keeps its order.
fn numbers_changed(
    input: &str,
    output: &str,
    corrected: bool,
    took_back: bool,
    scores: &[usize],
) -> bool {
    static MARKER_OR_ORDINAL: std::sync::LazyLock<regex::Regex> = std::sync::LazyLock::new(|| {
        regex::Regex::new(
            r"(?im)^\s*[0-9]+[.)]\s|\b(?:1(?:er|re)|[0-9]+(?:st|nd|rd|th|e|ème|º|ª))\b",
        )
        .unwrap()
    });
    let (before, after) = (numbers(input), numbers(output));
    let marked = |value: &String| value.contains(['§', '€', '$', '%', '£', '¥', '₹', '৳', '₨']);
    let spelled = |text| has_number_word(text, |code| leans_to(code, scores, 2));
    if before.is_empty() {
        return after.iter().any(marked) && !spelled(input);
    }
    if after.is_empty() {
        // An unrelated number word does not account for a missing legal
        // citation, percentage or amount.
        return !took_back
            && (before.iter().any(marked)
                || (!numbers(&MARKER_OR_ORDINAL.replace_all(input, "")).is_empty()
                    && !spelled(output)));
    }
    if before.len() == after.len() || !corrected {
        return before != after;
    }
    let mut remaining = before.iter();
    !after
        .iter()
        .all(|number| remaining.any(|candidate| candidate == number))
}

// French ne/n’ is handled separately: spoken French often drops it before pas.
const NEGATIONS: &[(&str, &str)] = &[
    ("en", "not never no nothing nobody none cannot don't doesn't didn't isn't aren't wasn't weren't won't can't couldn't shouldn't wouldn't haven't hasn't hadn't mustn't needn't shan't"),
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
const CORRECTION_NO: &[&str] = &["no", "nao", "nie", "nein", "nee", "non"];
/// The "no" that only answers or takes back, never negates a verb, so a bare
/// one whose preceding word is gone is a correction ("um 3 nein um 4").
const BARE_NO: &[&str] = &["no", "nein", "nee"];
const CORRECTION_CUES: &str =
    "wait sorry mean actually rather scratch espera digo perdon quer queria czekaj znaczy pardon plutot scusa";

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
    fn tally(words: &[String]) -> std::collections::HashMap<&str, usize> {
        let mut counts = std::collections::HashMap::new();
        for word in words {
            *counts.entry(word.as_str()).or_default() += 1;
        }
        counts
    }
    let (said, kept) = (tally(input), tally(output));
    let count = |counts: &std::collections::HashMap<&str, usize>, word: &String| {
        counts.get(word.as_str()).copied().unwrap_or(0)
    };
    (1..input.len())
        .filter(|&index| {
            CORRECTION_NO.contains(&input[index].as_str())
                && (input.get(index + 1).is_some_and(|next| CUES.contains(next))
                    || (language != "es"
                        && BARE_NO.contains(&input[index].as_str())
                        && count(&kept, &input[index - 1]) < count(&said, &input[index - 1])))
        })
        .collect()
}

/// Negations among `words`; a repeat counts once ("no, no, no").
fn negation_count(words: &[String], negates: impl Fn(&String) -> bool) -> usize {
    words
        .iter()
        .enumerate()
        .filter(|(index, word)| negates(word) && (*index == 0 || words[index - 1] != **word))
        .count()
}

/// These markers also carry content (e.g. English "sin" is not Spanish
/// "without"). Do not add them to the language-independent skipped words.
fn qualifier_count(words: &[String], scores: &[usize]) -> usize {
    let paired = words.iter().any(|word| word == "weder");
    negation_count(words, |word| {
        let code = match word.as_str() {
            "without" | "neither" | "nor" => "en",
            "ohne" | "weder" => "de",
            "noch" if paired => "de",
            "sans" => "fr",
            "sin" => "es",
            "nessun" | "senza" => "it",
            "sem" => "pt",
            "zonder" => "nl",
            "bez" => "pl",
            _ => return false,
        };
        leans_to(code, scores, 2)
    })
}

/// A standalone ne (including elided n’) can carry the entire negation in
/// formal French. With a second negative, restoring or omitting it is normal.
fn french_ne_changed(input: &str, output: &str) -> bool {
    static NE: std::sync::LazyLock<regex::Regex> =
        std::sync::LazyLock::new(|| regex::Regex::new(r"(?i)\b(?:ne\b|n['’]\p{L})").unwrap());
    // Do not let a pas in another sentence mask a deletion, or let a
    // punctuation-only edit change the decision.
    let unpaired = |text: &str| {
        text.split(['.', '!', '?', ';', '\n'])
            .map(|sentence| {
                let count = NE.find_iter(sentence).count();
                if count == 0 {
                    return 0;
                }
                let partners = plain_words(sentence)
                    .iter()
                    .filter(|word| {
                        matches!(
                            word.as_str(),
                            "pas" | "jamais" | "rien" | "personne" | "aucun" | "aucune"
                        )
                    })
                    .count();
                count.saturating_sub(partners)
            })
            .sum::<usize>()
    };
    NE.find_iter(input).count() != NE.find_iter(output).count()
        && unpaired(input) != unpaired(output)
}

/// The count of negations changed beyond what a correction that took back a
/// negation ("Tuesday no Wednesday") explains, in the lists of every language
/// the input leans to, or of every language when the text is too short to
/// name one ("Müller no bebe café", "do not call Müller"). Only Polish
/// letters make a short "no" a filler ("no dobra, wpisz hasło"); without
/// them a dropped "no" costs an unpolished take.
fn negation_changed(input: &str, output: &str, scores: &[usize]) -> bool {
    static LISTS: std::sync::LazyLock<Vec<BTreeSet<String>>> =
        std::sync::LazyLock::new(|| NEGATIONS.iter().map(|(_, words)| word_set(words)).collect());
    let short = scores.iter().copied().max().unwrap_or(0) < 2;
    let filler_no = short && short_text_hint(input, scores) == Some("pl");
    let lists: Vec<&BTreeSet<String>> = NEGATIONS
        .iter()
        .enumerate()
        .filter(|(_, (code, _))| short || leans_to(code, scores, 1))
        .map(|(index, _)| &LISTS[index])
        .collect();
    let negates = |word: &String| {
        !(filler_no && word == "no") && lists.iter().any(|list| list.contains(word))
    };
    let (before, after) = (negation_words(input), negation_words(output));
    let language = language_of(input, scores);
    let said = negation_count(&before, negates);
    let taken_back = corrections(&before, &after, language)
        .into_iter()
        .filter(|&index| negates(&before[index]))
        .count();
    let kept = negation_count(&after, negates);
    kept > said
        || kept + taken_back < said
        || qualifier_count(&before, scores) != qualifier_count(&after, scores)
        || ((language == "fr" || language.is_empty()) && french_ne_changed(input, output))
}

/// A cleanup that changed what was said rather than how it is written. Text
/// with no function words of a known language is not checked for a switch.
fn meaning_changed(
    input: &str,
    output: &str,
    known_terms: &str,
    author: Author,
) -> Option<OutputGuardReason> {
    let scores = language_scores(input);
    let (before, after) = (plain_words(input), plain_words(output));
    let language = language_of(input, &scores);
    static CUES: std::sync::LazyLock<BTreeSet<String>> =
        std::sync::LazyLock::new(|| word_set(CORRECTION_CUES));
    let took_back = !corrections(&before, &after, language).is_empty();
    let corrected = took_back || before.iter().any(|word| CUES.contains(word));
    if leading_language(&scores).is_some_and(|own| switched_language(own, input, output)) {
        // Adding just Italian "non" can break a French/Italian tie on
        // "il ... la". Report the negation, not a spurious translation.
        if before.len().abs_diff(after.len()) == 1 {
            let (short, long) = if before.len() < after.len() {
                (&before, &after)
            } else {
                (&after, &before)
            };
            let common = short.iter().zip(long).take_while(|(a, b)| a == b).count();
            if short[common..] == long[common + 1..] && negation_changed(input, output, &scores) {
                return Some(OutputGuardReason::ChangedNegation);
            }
        }
        return Some(OutputGuardReason::ChangedLanguage);
    }
    if numbers_changed(input, output, corrected, took_back, &scores) {
        return Some(OutputGuardReason::ChangedNumber);
    }
    if negation_changed(input, output, &scores) {
        return Some(OutputGuardReason::ChangedNegation);
    }
    content_changed(input, output, language, known_terms)
        .or_else(|| structure_changed(input, output, author))
}

/// Hesitations as engines write them; a cleanup removes them.
const HESITATIONS: &str =
    "um umm uh uhh erm er hmm mm äh ähm öhm euh heu eh em ehm hum ahn yyy eee";
/// Words that carry no content of their own beyond the function words of
/// FUNCTION_WORDS: pronouns that only point back, auxiliaries, the stems
/// English contractions leave ("don" of "don't"), discourse fillers a cleanup
/// may drop, and the names of marks a cleanup writes as marks ("comma" becomes
/// ","), and "dizer" of the Portuguese cue "quer dizer" (on its own "dizer"
/// is "to say", never a correction). Modal verbs ("must", "may") and the
/// pronouns that name who ("she", "him") are content.
const NOT_CONTENT: &str = "you your yours we our us they them its me myself mine \
    have had did done does doing being been am \
    let ve re don doesn didn isn aren wasn weren haven hasn hadn \
    just really basically like then well okay yeah hey also very quite dizer \
    comma period dot colon semicolon dash hyphen slash question exclamation mark quote \
    komma punkt doppelpunkt virgule point coma punto virgola ponto vírgula punt przecinek kropka";
/// How far back a correction may take words: "send it to John no actually
/// to Mary" drops "John" five words before the cue.
const TAKEN_BACK_WINDOW: usize = 8;

/// Spoken hedges and address terms Clean mode may trim, without making the
/// same letters meaningless everywhere. Boundary words ("man", "right") need
/// discourse-marker evidence: a separating pause or a standalone one-word
/// sentence. "Turn right" and "the right man" therefore stay content even at
/// a clause edge. This exception applies only to words omitted from the input:
/// newly invented words are never excused by it.
fn droppable_spoken_hedge(words: &[String], index: usize, marks: &[Mark]) -> bool {
    let word = words[index].as_str();
    if matches!(
        word,
        "actually" | "honestly" | "literally" | "anyway" | "anyways" | "kinda" | "sorta"
    ) {
        return true;
    }
    let mark_before = index
        .checked_sub(1)
        .and_then(|before| marks.get(before))
        .copied()
        .unwrap_or(Mark::None);
    let mark_after = marks.get(index).copied().unwrap_or(Mark::None);
    let comma_before = mark_before == Mark::Comma;
    let comma_after = mark_after == Mark::Comma;
    let sentence_start = index == 0 || mark_before == Mark::End;
    let sentence_end = index + 1 == words.len() || mark_after == Mark::End;
    let separated_at_sentence_edge =
        (sentence_start && comma_after) || (sentence_end && comma_before);
    let standalone_sentence = sentence_start && mark_after == Mark::End;
    let direction_or_contrast = |candidate: Option<&String>| {
        candidate.is_some_and(|w| {
            matches!(
                w.as_str(),
                "left" | "wrong" | "up" | "down" | "straight" | "center" | "centre"
            )
        })
    };
    let direction_or_contrast_neighbor =
        direction_or_contrast(index.checked_sub(1).and_then(|before| words.get(before)))
            || direction_or_contrast(words.get(index + 1));
    let starts_comma_list =
        sentence_start && comma_after && marks.get(index + 1).copied() == Some(Mark::Comma);
    if matches!(word, "man" | "bro" | "whatever" | "though")
        && !starts_comma_list
        && (separated_at_sentence_edge || standalone_sentence)
    {
        return true;
    }
    if word == "right"
        && !direction_or_contrast_neighbor
        && !starts_comma_list
        && (separated_at_sentence_edge || standalone_sentence)
    {
        return true;
    }
    let near_previous = |offset: usize, needle: &str| {
        index
            .checked_sub(offset)
            .is_some_and(|at| words.get(at).is_some_and(|word| word == needle))
    };
    let near_next =
        |offset: usize, needle: &str| words.get(index + offset).is_some_and(|word| word == needle);
    match word {
        // Only the full conversational tail "or something/things like that"
        // is expendable. "Bring the things" and "I need something" are not.
        "something" | "stuff" | "thing" | "things" => {
            let or_before = near_previous(1, "or") || near_previous(2, "or");
            let like_offset = [1, 2].into_iter().find(|offset| near_next(*offset, "like"));
            or_before && like_offset.is_some_and(|offset| near_next(offset + 1, "that"))
        }
        _ => false,
    }
}

/// Lowercase words without accents, split at apostrophes ("l'hôpital" is
/// "l" and "hopital"), with "No." before a number read as "number" and
/// English contractions read out ("can't" is "can not", "won't" is "will
/// not", "I'll" is "I will", "she'd" is "she would"; "she had" then reads
/// as a lost "would", a rejection on the safe side).
fn content_tokens(text: &str) -> Vec<String> {
    use unicode_normalization::{char::is_combining_mark, UnicodeNormalization};
    static ABBREVIATION: std::sync::LazyLock<regex::Regex> =
        std::sync::LazyLock::new(|| regex::Regex::new(r"(?i)\bno\.\s*([0-9])").unwrap());
    let mut tokens: Vec<String> = ABBREVIATION
        .replace_all(text, "number $1")
        .to_lowercase()
        .nfkd()
        .filter(|c| !is_combining_mark(*c))
        .collect::<String>()
        .split(|c: char| !c.is_alphanumeric())
        .filter(|word| !word.is_empty())
        .map(str::to_string)
        .collect();
    for index in 0..tokens.len() {
        if tokens[index] == "ll" {
            tokens[index] = "will".into();
        } else if index > 0
            && tokens[index] == "d"
            && ["i", "you", "he", "she", "we", "they", "it", "that", "who"]
                .contains(&tokens[index - 1].as_str())
        {
            tokens[index] = "would".into();
        } else if index > 0 && tokens[index] == "t" && tokens[index - 1].ends_with('n') {
            tokens[index] = "not".into();
            let stem = match tokens[index - 1].as_str() {
                "won" => "will",
                "shan" => "shall",
                "couldn" => "could",
                "wouldn" => "would",
                "shouldn" => "should",
                "mustn" => "must",
                _ => continue,
            };
            tokens[index - 1] = stem.into();
        }
    }
    tokens
}

/// A word in a script without spaces between words (Chinese, Japanese,
/// Thai, Lao, Khmer, Burmese), which may be a whole phrase.
fn unspaced_script(text: &str) -> bool {
    text.chars().any(|c| {
        matches!(c as u32,
            0x0E00..=0x0EFF | 0x1000..=0x109F | 0x1780..=0x17FF
                | 0x3040..=0x30FF | 0x3400..=0x4DBF | 0x4E00..=0x9FFF)
    })
}

/// A number said in words ("five", "einundzwanzig").
fn is_number_word(word: &str) -> bool {
    has_number_word(word, |_| true)
}

/// Ordinal words that are not a number word and an ending, of each language
/// the replay covers, without accents.
const IRREGULAR_ORDINALS: &str = "first second third fifth eighth ninth twelfth \
    premier premiere seconde cinquieme neuvieme erste zweite dritte siebte achte \
    primo prima secondo seconda terzo terza quarto quarta quinto quinta sesto sesta \
    settimo settima ottavo ottava nono nona decimo decima primero primera segundo \
    segunda tercero tercera cuarto cuarta sexto sexta septimo septima octavo octava \
    noveno novena primeiro primeira terceiro terceira setimo setima oitavo oitava \
    eerste tweede derde vierde vijfde zesde zevende achtste negende tiende \
    pierwszy pierwsza drugi druga trzeci trzecia czwarty czwarta piaty piata \
    szosty szosta siodmy siodma osmy osma dziewiaty dziewiata dziesiaty dziesiata";

/// An ordinal said in words ("fourth", "deuxième", "zwanzigste",
/// "undicesimo"), which a cleanup may write as "4th", "2e", "20." or "11º".
/// Its value is not compared, as numbers_changed leaves ordinals alone.
fn is_ordinal_word(word: &str) -> bool {
    static IRREGULAR: std::sync::LazyLock<BTreeSet<String>> =
        std::sync::LazyLock::new(|| word_set(IRREGULAR_ORDINALS));
    IRREGULAR.contains(word)
        || [
            "ieth", "th", "ieme", "eme", "ste", "te", "esimo", "esima", "de",
        ]
        .iter()
        .filter_map(|ending| word.strip_suffix(ending))
        .any(|stem| {
            !stem.is_empty()
                && ["", "e", "i", "y"]
                    .iter()
                    .any(|vowel| is_number_word(&format!("{stem}{vowel}")))
        })
}

/// A word that carries what was said: three letters or more, or an
/// identifier that starts with a letter ("ab123", "mp3"; "3pm" and "2nd" are
/// numbers), and not a function word of a known language, a hesitation, a
/// correction cue or a negation (negation_changed counts those, so "do not"
/// and "don't" agree). Numbers in words are content, also where another
/// language uses the word as a function word (Spanish "dos").
fn is_content(word: &str) -> bool {
    let identifier =
        word.starts_with(char::is_alphabetic) && word.chars().any(|c| c.is_ascii_digit());
    (identifier || word.chars().filter(|c| c.is_alphabetic()).count() >= 3)
        && (!skipped(word) || is_number_word(word))
}

/// A word a correction's new wording may lose: a function word, hesitation or
/// correction cue, and "dizer" of the cue "quer dizer".
fn passing(word: &str) -> bool {
    static PASSING: std::sync::LazyLock<BTreeSet<String>> = std::sync::LazyLock::new(|| {
        FUNCTION_WORDS
            .iter()
            .flat_map(|(_, words)| plain_words(words))
            .chain(plain_words(HESITATIONS))
            .chain(plain_words(CORRECTION_CUES))
            .chain(CORRECTION_NO.iter().map(|word| word.to_string()))
            .chain(["dizer".to_string()])
            .collect()
    });
    PASSING.contains(word)
}

/// A word that says something however short ("Ed", "4"): not a function
/// word, hesitation, correction cue or negation.
fn is_said(word: &str) -> bool {
    word.chars().any(|c| c.is_ascii_digit()) || !skipped(word)
}

fn skipped(word: &str) -> bool {
    static SKIP: std::sync::LazyLock<BTreeSet<String>> = std::sync::LazyLock::new(|| {
        FUNCTION_WORDS
            .iter()
            .flat_map(|(_, words)| plain_words(words))
            .chain(plain_words(HESITATIONS))
            .chain(plain_words(CORRECTION_CUES))
            .chain(plain_words(NOT_CONTENT))
            .chain(NEGATIONS.iter().flat_map(|(_, words)| plain_words(words)))
            .collect()
    });
    SKIP.contains(&word.replace('ß', "ss")) || SKIP.contains(word)
}

/// Two or three neighbouring words may be one written word ("chat gpt" and
/// "chatgpt", "can not" and "cannot", "to do" and "todo"), unless a function
/// word, the article "a" included, is glued to a content word ("the rapist"
/// is not "therapist", "a part" is not "apart").
fn joinable(words: &[String]) -> bool {
    static FUNCTION: std::sync::LazyLock<BTreeSet<String>> = std::sync::LazyLock::new(|| {
        let negations: BTreeSet<String> = NEGATIONS
            .iter()
            .flat_map(|(_, words)| plain_words(words))
            .collect();
        FUNCTION_WORDS
            .iter()
            .flat_map(|(_, words)| plain_words(words))
            .filter(|word| (word.chars().count() >= 2 || word == "a") && !negations.contains(word))
            .collect()
    });
    !(words.iter().any(|word| FUNCTION.contains(word)) && words.iter().any(|word| is_content(word)))
}

/// The words of a text, and its neighbouring words joined, for lookups.
struct WordIndex {
    words: std::collections::HashSet<String>,
    joined: std::collections::HashSet<String>,
}

impl WordIndex {
    fn new(words: &[String]) -> Self {
        let joined = (2..=3)
            .flat_map(|len| words.windows(len))
            .filter(|window| joinable(window))
            .map(|window| window.concat())
            .collect();
        Self {
            words: words.iter().cloned().collect(),
            joined,
        }
    }
}

/// The word at `at` of `own` is in `other`, as itself or joined or split.
fn found_in(own: &[String], at: usize, other: &WordIndex) -> bool {
    let word = &own[at];
    other.words.contains(word)
        || other.joined.contains(word)
        || (2..=3).any(|len| {
            (at.saturating_sub(len - 1)..=at)
                .filter(|start| start + len <= own.len())
                .map(|start| &own[start..start + len])
                .any(|window| joinable(window) && other.words.contains(&window.concat()))
        })
}

/// Groups positions of `words` that follow each other with only non-content
/// words between them: "cube cuttle" is one stretch.
fn stretches(positions: &[usize], words: &[String]) -> Vec<Vec<usize>> {
    let mut groups: Vec<Vec<usize>> = Vec::new();
    for (n, &position) in positions.iter().enumerate() {
        let joins = n > 0
            && !words[positions[n - 1] + 1..position]
                .iter()
                .any(|w| is_content(w));
        match groups.last_mut() {
            Some(group) if joins => group.push(position),
            _ => groups.push(vec![position]),
        }
    }
    groups
}

/// Every content word that was said survives, unless the speaker took it
/// back (up to a few words before "no wait", "sorry", "nein"..., when the
/// word they said instead, the first after the cue, survives), and every
/// content word of the output was said: it is in the input, or it is one
/// known term (the user's dictionary, a phrase of the text around the
/// cursor) written in place of one stretch of up to three misheard words. A misheard word is put right only from the known terms:
/// letter similarity cannot tell "summarise" put right as "summarize" from
/// "Christina" changed to "Christine" (both 0.89; MOI-1319). Numbers in words
/// and ordinals may become digits and digits words ("21" as
/// "einundzwanzig", "19" as "XIX", "1st" as "first"), and nothing else may
/// come with them. Negations are counted by negation_changed.
/// A whole switch of function words reads as a changed language. Words in
/// scripts without spaces are not checked: they cannot be told apart.
fn content_changed(
    input: &str,
    output: &str,
    language: &str,
    known_terms: &str,
) -> Option<OutputGuardReason> {
    static CUES: std::sync::LazyLock<BTreeSet<String>> =
        std::sync::LazyLock::new(|| word_set(CORRECTION_CUES));
    // The spoken symbols of a command, flag or file name: the word after one
    // is part of it however short ("rm dash rf", "changelog dot md").
    static SYMBOLS: std::sync::LazyLock<BTreeSet<String>> =
        std::sync::LazyLock::new(|| word_set("dash hyphen slash backslash dot underscore"));
    let spaced = |text: &str| -> Vec<String> {
        content_tokens(text)
            .into_iter()
            .filter(|word| !unspaced_script(word))
            .collect()
    };
    let (before, after) = (spaced(input), spaced(output));
    let input_marked = marked_words(input);
    let marked_before: Vec<(String, Mark)> = input_marked
        .words
        .into_iter()
        .zip(input_marked.marks)
        .filter(|(word, _)| !unspaced_script(word))
        .collect();
    let hedge_marks: Vec<Mark> = if marked_before.len() == before.len()
        && marked_before
            .iter()
            .zip(&before)
            .all(|((marked, _), word)| marked == word)
    {
        marked_before.into_iter().map(|(_, mark)| mark).collect()
    } else {
        vec![Mark::None; before.len()]
    };
    let (said, written) = (WordIndex::new(&before), WordIndex::new(&after));
    // The parts of a command, flag or file name written as one word
    // ("rm-rf", "-rf", "notes_v2.md"), however short.
    let compound: BTreeSet<String> = input
        .split_whitespace()
        .filter(|word| {
            let chars: Vec<char> = word.chars().collect();
            let flag = chars.len() > 1 && chars[0] == '-' && chars[1].is_alphanumeric();
            flag || chars.windows(3).any(|w| {
                w[0].is_alphanumeric()
                    && matches!(w[1], '-' | '.' | '/' | '\\' | '_')
                    && w[2].is_alphanumeric()
            })
        })
        .flat_map(&spaced)
        .collect();
    let tally = |words: &[String], word: &String| words.iter().filter(|w| *w == word).count();
    let has_digit = |word: &String| word.chars().any(|c| c.is_ascii_digit());
    let replaced = |m: usize| {
        before[m + 1..]
            .iter()
            .take(TAKEN_BACK_WINDOW)
            .position(|word| is_said(word))
            .is_some_and(|k| found_in(&before, m + 1 + k, &written))
    };
    let taken: Vec<usize> = corrections(&before, &after, language)
        .into_iter()
        .chain((0..before.len()).filter(|&i| CUES.contains(&before[i])))
        .filter(|&m| replaced(m))
        .collect();
    let mut taken_back = vec![false; before.len()];
    for &m in &taken {
        taken_back[m.saturating_sub(TAKEN_BACK_WINDOW)..=m].fill(true);
    }
    // The words that lead the new wording carry it however small ("no just
    // the brief recap" restricts it): only function words, hesitations and
    // cues may go before its first word that says something.
    // Which said word survived where a word is said twice ("just send … no
    // just the brief recap"); counts stand in when the texts are too long.
    let kept: Option<BTreeSet<usize>> =
        align(&before, &after).map(|pairs| pairs.into_iter().map(|(i, _)| i).collect());
    let new_wording = taken.iter().flat_map(|&m| {
        before[m + 1..]
            .iter()
            .take_while(|word| !is_said(word))
            .enumerate()
            .map(move |(k, _)| m + 1 + k)
    });
    let romans: std::collections::HashSet<String> = roman_numerals(input)
        .union(&roman_numerals(output))
        .cloned()
        .collect();
    let number = |word: &String| is_number_word(word) || romans.contains(word);
    let digits = |words: &[String]| words.iter().filter(|w| has_digit(w)).count();
    let wrote_digits = digits(&after) > digits(&before);
    let spelled_out = digits(&before) > digits(&after);
    let lost: Vec<usize> = (0..before.len())
        .filter(|&i| {
            ((is_content(&before[i]) && !droppable_spoken_hedge(&before, i, &hedge_marks))
                || (i > 0 && SYMBOLS.contains(&before[i - 1]))
                || compound.contains(&before[i]))
                && !taken_back[i]
                && !found_in(&before, i, &written)
        })
        .filter(|&i| !(wrote_digits && (number(&before[i]) || is_ordinal_word(&before[i]))))
        .chain(new_wording.filter(|&i| {
            !passing(&before[i])
                && kept.as_ref().map_or_else(
                    || tally(&after, &before[i]) < tally(&before, &before[i]),
                    |kept| !kept.contains(&i),
                )
        }))
        .collect::<BTreeSet<usize>>()
        .into_iter()
        .collect();
    // A known spelling already present is not a mishearing. Protect the
    // complete entry, including short tokens like "AG", unless taken back.
    let entries = || known_terms.split([',', ';', '\n', '.', '!', '?']);
    if before != after
        && entries().any(|entry| {
            let term = content_tokens(entry);
            let Some(first) = term.first() else {
                return false;
            };
            if !said.words.contains(first)
                || !before
                    .windows(term.len())
                    .enumerate()
                    .any(|(i, words)| words == term && !taken_back[i])
                || after.windows(term.len()).any(|words| words == term)
            {
                return false;
            }
            let joined = term.concat();
            !written.joined.contains(&joined) && !written.words.contains(&joined)
        })
    {
        return Some(OutputGuardReason::ChangedContent);
    }
    let terms = WordIndex::new(&content_tokens(known_terms));
    let (from_terms, new_words): (Vec<usize>, Vec<usize>) = (0..after.len())
        .filter(|&j| is_content(&after[j]) && !found_in(&after, j, &said))
        .partition(|&j| found_in(&after, j, &terms));
    let invented = new_words
        .iter()
        .any(|&j| !(spelled_out && (number(&after[j]) || is_ordinal_word(&after[j]))));
    let misheard = stretches(&lost, &before);
    let written_terms = stretches(&from_terms, &after);
    let one_term = |group: &Vec<usize>| {
        entries().any(|term| {
            let term = WordIndex::new(&content_tokens(term));
            group.iter().all(|&j| found_in(&after, j, &term))
        })
    };
    if !invented
        && !repeated(&before, &after, output)
        && misheard.len() == written_terms.len()
        && misheard.iter().all(|group| group.len() <= 3)
        && written_terms.iter().all(one_term)
    {
        return None;
    }
    let lead = |words: &[String]| {
        let scores = language_scores(&words.join(" "));
        leading_language(&scores).filter(|&index| scores[index] >= 2)
    };
    match (lead(&before), lead(&after)) {
        (Some(was), Some(now)) if was != now => Some(OutputGuardReason::ChangedLanguage),
        _ => Some(OutputGuardReason::ChangedContent),
    }
}

/// Content words the speaker said, written more often than they were said,
/// beyond REPEATED_WORDS, or a sentence of two or more words written more
/// often than it was said: a sentence repeated or looped. Words nobody said
/// ("three" for "3") are not repeats.
fn repeated(before: &[String], after: &[String], output: &str) -> bool {
    let mut counts = std::collections::HashMap::<&str, isize>::new();
    for word in before.iter().filter(|word| is_content(word)) {
        *counts.entry(word.as_str()).or_default() -= 1;
    }
    let mut extra = 0;
    for word in after.iter().filter(|word| is_content(word)) {
        if let Some(count) = counts.get_mut(word.as_str()) {
            *count += 1;
            extra += isize::from(*count > 0);
        }
    }
    let mut sentences: Vec<Vec<String>> = vec![Vec::new()];
    for (clause, mark) in clauses(output) {
        if let Some(sentence) = sentences.last_mut() {
            sentence.extend(
                content_tokens(clause)
                    .into_iter()
                    .filter(|word| !unspaced_script(word)),
            );
        }
        if mark == Mark::End {
            sentences.push(Vec::new());
        }
    }
    let said = |sentence: &[String]| {
        before
            .windows(sentence.len())
            .filter(|window| *window == sentence)
            .count()
    };
    extra > REPEATED_WORDS
        || sentences
            .iter()
            .filter(|sentence| sentence.len() >= 2)
            .any(|sentence| {
                sentences.iter().filter(|other| *other == sentence).count() > said(sentence).max(1)
            })
}

const REPEATED_WORDS: isize = 2;

/// The most words a speaker may say with no sentence end before Polish must
/// not place one: past this, a model guesses which sentence a condition,
/// subject or step belongs to ("pick them up on saturday if they are ready the
/// assistant said"). VOIC-34 round 3: 13 of 30 long unpunctuated dictations
/// changed meaning that way after the content guard, none of the punctuated
/// ones. 60 is the lowest bound no short take of any engine passes (5,203
/// FLEURS takes) that still covers every failing long input (VOIC-34 Part E).
pub const LONG_UNPUNCTUATED_WORDS: usize = 60;

/// What follows a word: nothing, a comma, another pause (":" or ";", or a
/// list break) or a sentence end.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Mark {
    None,
    Comma,
    Pause,
    /// "(" or a dash: an aside, which may stand where a sentence ended.
    Aside,
    End,
}

impl Mark {
    fn clausal_pause(self) -> bool {
        matches!(self, Self::Comma | Self::Pause)
    }
}

/// The text cut after each mark: a sentence end is ".", "?", "!" or "…"
/// before a space or the end of the text, a line break, or "。", "！", "？";
/// a pause is ",", ":" or ";" before a space, or a line break before a list
/// item ("- ", "* ", "• ", "2. ") or a sentence mark that ends one; an aside
/// is "(" or a dash after a space. A line break before a lowercase word,
/// "3.5", "10:30", "1,000" and an abbreviation before a lowercase word or a
/// number ("etc. of", "No. 42") are not marks.
/// A spoken sentence end that names nothing else, which Polish may write as
/// the mark when spoken punctuation left it as a word ("Friday period we").
const DICTATED_ENDS: &[&str] = &["period", "punkt", "kropka"];

/// Abbreviations a dot ends inside a sentence.
const ABBREVIATIONS: &[&str] = &[
    "etc", "vs", "approx", "cf", "usw", "bzw", "ca", "no", "nr", "abs",
];

fn clauses(text: &str) -> Vec<(&str, Mark)> {
    let chars: Vec<(usize, char)> = text.char_indices().collect();
    let closing = |c: char| {
        matches!(
            c,
            '"' | '\'' | ')' | ']' | '\u{201d}' | '\u{2019}' | '\u{bb}'
        )
    };
    let mut parts = Vec::new();
    let mut start = 0;
    for (n, &(index, c)) in chars.iter().enumerate() {
        let spaced = || {
            chars[n + 1..]
                .iter()
                .map(|&(_, c)| c)
                .find(|&c| !closing(c))
                .is_none_or(char::is_whitespace)
        };
        let next = || {
            chars[n + 1..]
                .iter()
                .map(|&(_, c)| c)
                .filter(|&c| !closing(c) && !c.is_whitespace())
        };
        let lowercase_next = || {
            next()
                .next()
                .is_some_and(|c| c.is_lowercase() || c.is_ascii_digit())
        };
        let list_item = || {
            let broken = c == '\n'
                || chars[n + 1..]
                    .iter()
                    .map(|&(_, c)| c)
                    .take_while(|&c| c.is_whitespace() || closing(c))
                    .any(|c| c == '\n');
            let mut rest = next();
            if !broken {
                return false;
            }
            match rest.next() {
                Some('-' | '*' | '\u{2022}') => true,
                Some(digit) if digit.is_ascii_digit() => rest
                    .find(|c| !c.is_ascii_digit())
                    .is_some_and(|c| c == '.' || c == ')'),
                _ => false,
            }
        };
        let abbreviation = || {
            let word: String = text[..index]
                .chars()
                .rev()
                .take_while(|c| c.is_alphabetic())
                .collect::<Vec<char>>()
                .into_iter()
                .rev()
                .collect::<String>()
                .to_lowercase();
            ABBREVIATIONS.contains(&word.as_str())
        };
        let mark = match c {
            '\n' if lowercase_next() => continue,
            '\n' if list_item() => Mark::Pause,
            '\n' | '\u{3002}' | '\u{ff01}' | '\u{ff1f}' => Mark::End,
            '.' if spaced() && lowercase_next() && abbreviation() => continue,
            '.' | '?' | '!' if spaced() && list_item() => Mark::Pause,
            '.' | '?' | '!' | '\u{2026}' if spaced() => Mark::End,
            ',' if spaced() => Mark::Comma,
            ':' | ';' if spaced() => Mark::Pause,
            '(' | '\u{2013}' | '\u{2014}'
                if n.checked_sub(1)
                    .is_some_and(|before| chars[before].1.is_whitespace()) =>
            {
                Mark::Aside
            }
            _ => continue,
        };
        let cut = index + c.len_utf8();
        parts.push((&text[start..cut], mark));
        start = cut;
    }
    parts.push((&text[start..], Mark::End));
    parts
}

/// The words of a text as content_tokens reads them, with the mark after
/// each and the number of words (as spaces separate them) in its sentence.
struct MarkedWords {
    words: Vec<String>,
    marks: Vec<Mark>,
    sentence_words: Vec<usize>,
}

fn marked_words(text: &str) -> MarkedWords {
    let (mut words, mut marks, mut sentence_words) = (Vec::new(), Vec::new(), Vec::new());
    let mut spoken = 0;
    for (clause, mark) in clauses(text) {
        let tokens = content_tokens(clause);
        spoken += clause.split_whitespace().count();
        if let Some(last) = tokens.len().checked_sub(1) {
            marks.extend(
                (0..tokens.len()).map(|index| if index == last { mark } else { Mark::None }),
            );
            words.extend(tokens);
        } else if let (Mark::End, Some(previous)) = (mark, marks.last_mut()) {
            *previous = Mark::End;
        }
        if mark == Mark::End {
            sentence_words.resize(words.len(), spoken);
            spoken = 0;
        }
    }
    MarkedWords {
        words,
        marks,
        sentence_words,
    }
}

/// The text has more than LONG_UNPUNCTUATED_WORDS words with no sentence end
/// between them (spoken punctuation is already written as marks), so the
/// built-in model would have to guess where each sentence ends, and the guard
/// rejects every end it adds there. Such text is not sent to it: the
/// speaker's words are kept. The whole take is kept, not only the long stretch: Polish
/// styles, keep-words and the cursor context work on the take as one text.
pub fn long_unpunctuated(text: &str) -> bool {
    marked_words(text)
        .sentence_words
        .iter()
        .any(|&words| words > LONG_UNPUNCTUATED_WORDS)
}

/// The longest common subsequence of two word lists, as (input, output)
/// position pairs in order; None when the texts are too long to align
/// (about 2,000 words that differ on each side).
fn align(before: &[String], after: &[String]) -> Option<Vec<(usize, usize)>> {
    let head = before.iter().zip(after).take_while(|(a, b)| a == b).count();
    let tail = before[head..]
        .iter()
        .rev()
        .zip(after[head..].iter().rev())
        .take_while(|(a, b)| a == b)
        .count();
    let (a, b) = (
        &before[head..before.len() - tail],
        &after[head..after.len() - tail],
    );
    if a.len().saturating_mul(b.len()) > 4_000_000 {
        return None;
    }
    let width = b.len() + 1;
    let mut table = vec![0u16; (a.len() + 1) * width];
    for i in (0..a.len()).rev() {
        for j in (0..b.len()).rev() {
            table[i * width + j] = if a[i] == b[j] {
                table[(i + 1) * width + j + 1] + 1
            } else {
                table[(i + 1) * width + j].max(table[i * width + j + 1])
            };
        }
    }
    let mut pairs: Vec<(usize, usize)> = (0..head).map(|i| (i, i)).collect();
    let (mut i, mut j) = (0, 0);
    while i < a.len() && j < b.len() {
        if a[i] == b[j] {
            pairs.push((head + i, head + j));
            i += 1;
            j += 1;
        } else if table[(i + 1) * width + j] >= table[i * width + j + 1] {
            i += 1;
        } else {
            j += 1;
        }
    }
    pairs.extend((0..tail).map(|k| (before.len() - tail + k, after.len() - tail + k)));
    Some(pairs)
}

/// For each word of one side, the nearest aligned word of that side at or
/// before it and at or after it, and the partner of each aligned word.
struct Anchors {
    partner: Vec<Option<usize>>,
    previous: Vec<Option<usize>>,
    next: Vec<Option<usize>>,
}

impl Anchors {
    fn new(len: usize, pairs: impl Iterator<Item = (usize, usize)>) -> Self {
        let mut partner = vec![None; len];
        for (own, other) in pairs {
            partner[own] = Some(other);
        }
        let mut previous = Vec::with_capacity(len);
        let mut last = None;
        for (index, found) in partner.iter().enumerate() {
            last = found.map(|_| index).or(last);
            previous.push(last);
        }
        let mut next = vec![None; len];
        let mut first = None;
        for index in (0..len).rev() {
            first = partner[index].map(|_| index).or(first);
            next[index] = first;
        }
        Self {
            partner,
            previous,
            next,
        }
    }

    /// The other side's words around the gap after `at`: the partners of the
    /// nearest aligned words before and after it.
    fn around(&self, at: usize) -> (Option<usize>, Option<usize>) {
        let partner = |own: Option<usize>| own.and_then(|own| self.partner[own]);
        (
            partner(self.previous[at]),
            partner(self.next.get(at + 1).copied().flatten()),
        )
    }
}

/// Articles and determiners of the languages the replay covers: the start of
/// a noun phrase.
const DETERMINERS: &str = "the a an this that these those my your his her our their \
    der die das den dem des ein eine einen einem le la les un une el los las una il lo gli uno \
    o os as um uma het een";

/// The most words a list item between two new pauses has ("the final release
/// candidate test"):
/// a longer stretch is a clause ("In Berlin, das eine der größten Städte
/// ist, gibt es …").
const LIST_ITEM_WORDS: usize = 5;

/// The words that join the last item of a list: "X, Y and Z".
const LIST_JOINS: &str = "and or und oder et ou y o e ed i oraz lub albo";

/// Polish changed the speaker's structure:
/// - A sentence end the input has stays in place (between the same two kept
///   words), as an end or at least a pause ("Er kam. Sie ging." may become
///   "Er kam, sie ging."), unless all the words on one side of it, up to the
///   next end, were dropped, or a correction there took words back.
/// - Output of the built-in model (`Author::BuiltIn`): a new sentence end
///   where the speaker's text has none is a guess at their structure, and a wrong guess moves a condition, subject or step to
///   another sentence (VOIC-34: real long takes broke this way inside runs of
///   56 and 57 words, so no length is safe, and one turned "suwerenne,
///   stabilne państwo" into two sentences, so a comma is no proof either).
///   It is fine where the speaker corrected themselves or said the end
///   ("period", "Punkt"), and at the very end of the text. A hosted model
///   (`Author::Hosted`) is held to this only where the speaker had a pause
///   mark (comma, colon, semicolon or list break).
/// - A list whose new commas or colons cut a word from the noun phrase after
///   it regroups the items ("fix: the header", "review, the draft test, the
///   export"): a list (its last item, after the last new pause, is joined by
///   "and" or "or", and one item between two new pauses has at most
///   LIST_ITEM_WORDS words) with new pauses before a determiner or a
///   content word (a pause before "but" or "then" joins clauses: "Quick
///   update: the export works, but search is broken"), one of them before a
///   determiner whose word before is not itself after one ("a charger, a
///   notebook" is a list of things).
/// - A function word replaced by one of another language only ("pero"
///   written as "but") is a changed language.
fn structure_changed(input: &str, output: &str, author: Author) -> Option<OutputGuardReason> {
    static SETS: std::sync::LazyLock<Vec<BTreeSet<String>>> = std::sync::LazyLock::new(|| {
        FUNCTION_WORDS
            .iter()
            .map(|(_, words)| plain_words(words).into_iter().collect())
            .collect()
    });
    static TAKES_BACK: std::sync::LazyLock<BTreeSet<String>> = std::sync::LazyLock::new(|| {
        word_set(CORRECTION_CUES)
            .into_iter()
            .chain(CORRECTION_NO.iter().map(|word| word.to_string()))
            .collect()
    });
    static DETERMINER: std::sync::LazyLock<BTreeSet<String>> =
        std::sync::LazyLock::new(|| word_set(DETERMINERS));
    static AND: std::sync::LazyLock<BTreeSet<String>> =
        std::sync::LazyLock::new(|| word_set(LIST_JOINS));
    let said = marked_words(input);
    let written = marked_words(output);
    let unbroken = marked_words(&output.replace('\n', " "));
    let (before, after) = (&said.words, &written.words);
    let Some(pairs) = align(before, after) else {
        return Some(OutputGuardReason::ChangedSentences);
    };
    let said_at = Anchors::new(before.len(), pairs.iter().copied());
    let written_at = Anchors::new(after.len(), pairs.iter().map(|&(i, j)| (j, i)));

    // A one-letter word names no language ("a" is an article in English and
    // a preposition in Spanish), except a conjunction said ("y", "e", "o").
    let languages = |word: &String, joins: bool| -> Vec<usize> {
        let named = word.chars().count() > 1 || (joins && AND.contains(word));
        (0..SETS.len())
            .filter(|&index| named && SETS[index].contains(word))
            .collect()
    };
    let end = (before.len(), after.len());
    let mut from = (0, 0);
    for &(i, j) in pairs.iter().chain(std::iter::once(&end)) {
        let translated = before[from.0..i].iter().any(|was| {
            let was = languages(was, true);
            !was.is_empty()
                && after[from.1..j].iter().any(|now| {
                    let now = languages(now, false);
                    !now.is_empty() && now.iter().all(|language| !was.contains(language))
                })
        });
        if translated {
            return Some(OutputGuardReason::ChangedLanguage);
        }
        from = (i + 1, j + 1);
    }

    for i in (0..before.len().saturating_sub(1)).filter(|&i| said.marks[i] == Mark::End) {
        let (Some(left), Some(right)) = said_at.around(i) else {
            continue;
        };
        if written.marks[left..right]
            .iter()
            .any(|&mark| mark != Mark::None)
        {
            continue;
        }
        let sentence_start = said.marks[..i]
            .iter()
            .rposition(|&mark| mark == Mark::End)
            .map_or(0, |at| at + 1);
        let sentence_end = said.marks[i + 1..]
            .iter()
            .position(|&mark| mark == Mark::End)
            .map_or(before.len(), |at| i + 2 + at);
        let dropped = |from: usize, to: usize| (from..to).all(|x| said_at.partner[x].is_none());
        let gap =
            said_at.previous[i].map_or(0, |at| at + 1)..said_at.next[i + 1].unwrap_or(before.len());
        let corrected = gap.into_iter().any(|x| TAKES_BACK.contains(&before[x]));
        if !dropped(sentence_start, i + 1) && !dropped(i + 1, sentence_end) && !corrected {
            return Some(OutputGuardReason::ChangedSentences);
        }
    }
    for j in (0..after.len().saturating_sub(1)).filter(|&j| written.marks[j] == Mark::End) {
        let (Some(left), Some(right)) = written_at.around(j) else {
            continue;
        };
        if author == Author::Hosted
            && (!said.marks[left..right]
                .iter()
                .any(|mark| mark.clausal_pause())
                || unbroken.marks.get(j) != Some(&Mark::End))
        {
            continue;
        }
        let corrected = (left..=right).any(|x| TAKES_BACK.contains(&before[x]));
        let dictated = (left + 1..right).any(|x| DICTATED_ENDS.contains(&before[x].as_str()));
        // A pause before "let's" can introduce an independent imperative
        // without changing its meaning ("…nonsense, let's try again.").
        let independent_imperative = before.get(right).is_some_and(|word| word == "let")
            && before.get(right + 1).is_some_and(|word| word == "s");
        if !said.marks[left..right].contains(&Mark::End)
            && !corrected
            && !dictated
            && !independent_imperative
        {
            return Some(OutputGuardReason::ChangedSentences);
        }
    }

    let new_pause = |j: usize| {
        written.marks[j].clausal_pause()
            && written_at.partner[j].is_some_and(|i| said.marks[i] == Mark::None)
            && after
                .get(j + 1)
                .is_some_and(|next| DETERMINER.contains(next) || !skipped(next))
    };
    let mut start = 0;
    for j in 0..after.len() {
        if written.marks[j] != Mark::End && j + 1 < after.len() {
            continue;
        }
        let pauses: Vec<usize> = (start..=j).filter(|&k| new_pause(k)).collect();
        let cuts_phrase = pauses.iter().any(|&k| {
            after
                .get(k + 1)
                .is_some_and(|next| DETERMINER.contains(next))
                && (k == 0 || !DETERMINER.contains(&after[k - 1]))
        });
        let last_item = pauses.last().map_or(&after[0..0], |&k| &after[k + 1..=j]);
        let listed = last_item.iter().any(|word| AND.contains(word));
        let short_item = pauses
            .windows(2)
            .any(|pair| pair[1] - pair[0] <= LIST_ITEM_WORDS);
        if short_item && cuts_phrase && listed {
            return Some(OutputGuardReason::ChangedSentences);
        }
        start = j + 1;
    }
    None
}

#[cfg(test)]
mod multilingual_tests;
#[cfg(test)]
mod protected_content_tests;
#[cfg(test)]
mod tests;
