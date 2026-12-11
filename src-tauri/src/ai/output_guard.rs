//! Content-only safety check. Reasons never contain input or provider output.
use std::collections::BTreeSet;

#[path = "clean_contract.rs"]
mod clean_contract;
pub(crate) use clean_contract::Projection as CleanProjection;

pub(crate) fn project_clean_dictation(
    input: &str,
    reply: &str,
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
    let projection = clean_contract::project(input, reply, language).ok_or_else(|| {
        check_clean_dictation(input, reply)
            .err()
            .unwrap_or(OutputGuardReason::ChangedContent)
    })?;
    check_clean_dictation(input, &projection.text)?;
    Ok(projection)
}

pub(crate) fn check_clean_dictation(input: &str, output: &str) -> Result<(), OutputGuardReason> {
    if input == output {
        return Ok(());
    }
    if output.chars().count() > input.chars().count().saturating_mul(2).saturating_add(24) {
        return Err(OutputGuardReason::Answered);
    }
    if clean_contract::preserves_words(input, output, language_of(input, &language_scores(input))) {
        structure_changed(input, output, Author::BuiltIn).map_or(Ok(()), Err)
    } else {
        Err(check(input, output, Author::BuiltIn)
            .err()
            .unwrap_or(OutputGuardReason::ChangedContent))
    }
}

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
    /// A word that was said is gone, or a word nobody said was added.
    #[error("changed_content")]
    ChangedContent,
    /// A sentence end the speaker made moved or went away, or Polish put one
    /// inside a long unpunctuated stretch.
    #[error("changed_sentences")]
    ChangedSentences,
    /// The text has a long stretch without a sentence end, so it was not sent
    /// to Polish (`long_unpunctuated`).
    #[error("long_unpunctuated")]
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
    meaning_changed(input, output, known_terms, author).map_or(Ok(()), Err)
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

/// The languages the input leans to: at least half the lead's function
/// words, or every language when the lead has fewer than `min_lead`. Close
/// languages (Spanish and Portuguese, German and Dutch) trade the lead on
/// short text.
fn leans_to(code: &str, scores: &[usize], min_lead: usize) -> bool {
    let lead = scores.iter().copied().max().unwrap_or(0);
    let score = FUNCTION_WORDS
        .iter()
        .position(|(lang, _)| *lang == code)
        .map_or(0, |index| scores[index]);
    lead < min_lead || score * 2 >= lead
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
    if before.is_empty() {
        return false;
    }
    if after.is_empty() {
        return !took_back
            && !numbers(&MARKER_OR_ORDINAL.replace_all(input, "")).is_empty()
            && !has_number_word(output, |code| leans_to(code, scores, 2));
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
    ("en", "not never no nothing nobody none cannot don't doesn't didn't isn't aren't wasn't weren't won't can't couldn't shouldn't wouldn't haven't hasn't hadn't mustn't needn't shan't"),
    ("de", "nicht nie niemals kein keine keinen keinem keiner keines nichts niemand"),
    ("fr", "pas jamais rien personne aucun aucune"),
    ("es", "no nunca jamás nada nadie ningún ninguno ninguna"),
    ("it", "non mai niente nulla nessuno nessuna"),
    ("pt", "não nunca jamais nada ninguém nenhum nenhuma"),
    ("nl", "niet nooit geen niets niemand"),
    ("pl", "nie nigdy nic nikt żaden żadna żadne"),
];

/// Text too short for its function words to name a language (fewer than two)
/// may still show it in its letters: "ł" is Polish, "ñ" Spanish, "ã"
/// Portuguese, "ß" German. "no quiero ir mañana" is Spanish, so its "no"
/// negates; "no dobra, wpisz hasło" is Polish, where "no" is a filler.
fn short_text_hint(text: &str, scores: &[usize]) -> Option<&'static str> {
    if scores.iter().copied().max().unwrap_or(0) >= 2 {
        return None;
    }
    let has = |letters: &str| text.to_lowercase().chars().any(|c| letters.contains(c));
    [
        ("pl", "łąęśćźżń"),
        ("es", "ñ¿¡"),
        ("pt", "ãõ"),
        ("de", "ßäöü"),
    ]
    .iter()
    .find(|(_, letters)| has(letters))
    .map(|(code, _)| *code)
}

/// The language of the input: the lead of its function words, or for short
/// text the hint of its letters.
fn language_of(text: &str, scores: &[usize]) -> &'static str {
    short_text_hint(text, scores)
        .or_else(|| leading_language(scores).map(|index| FUNCTION_WORDS[index].0))
        .unwrap_or("")
}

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
            (is_content(&before[i])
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
        known_terms
            .split([',', ';', '\n', '.', '!', '?'])
            .any(|term| {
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

/// What follows a word: nothing, a pause (",", ":" or ";") or a sentence end.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Mark {
    None,
    Pause,
    /// "(" or a dash: an aside, which may stand where a sentence ended.
    Aside,
    End,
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
const ABBREVIATIONS: &[&str] = &["etc", "vs", "approx", "cf", "usw", "bzw", "ca", "no", "nr"];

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
            ',' | ':' | ';' if spaced() => Mark::Pause,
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
            && (!said.marks[left..right].contains(&Mark::Pause)
                || unbroken.marks.get(j) != Some(&Mark::End))
        {
            continue;
        }
        let corrected = (left..=right).any(|x| TAKES_BACK.contains(&before[x]));
        let dictated = (left + 1..right).any(|x| DICTATED_ENDS.contains(&before[x].as_str()));
        if !said.marks[left..right].contains(&Mark::End) && !corrected && !dictated {
            return Some(OutputGuardReason::ChangedSentences);
        }
    }

    let new_pause = |j: usize| {
        written.marks[j] == Mark::Pause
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
mod tests {
    use super::*;

    /// The built-in model's guard, the strictest; hosted cases say so.
    fn check(input: &str, output: &str) -> Result<(), OutputGuardReason> {
        super::check(input, output, Author::BuiltIn)
    }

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
        assert_eq!(
            check("hello", &"é".repeat(34)),
            Err(OutputGuardReason::ChangedContent)
        );
        assert_eq!(
            check("hello", &"é".repeat(35)),
            Err(OutputGuardReason::Answered)
        );
        assert_eq!(
            check("please send draft tomorrow", "Send draft."),
            Err(OutputGuardReason::ChangedContent)
        );
        assert_eq!(
            check("please send draft tomorrow", "Draft."),
            Err(OutputGuardReason::Answered)
        );
    }

    #[test]
    fn a_known_term_may_only_replace_the_words_it_was_misheard_as() {
        let (said, fixed) = ("check the cube cuttle config", "Check the kubectl config.");
        assert_eq!(check(said, fixed), Err(OutputGuardReason::ChangedContent));
        assert!(check_with_terms(said, fixed, false, "kubectl, Voicetypr", Author::Hosted).is_ok());
        assert_eq!(
            check_with_terms(
                "call me tomorrow",
                "Call me tomorrow, Voicetypr.",
                false,
                "Voicetypr",
                Author::Hosted,
            ),
            Err(OutputGuardReason::ChangedContent)
        );
        assert_eq!(
            check_with_terms(
                "the package for alice arrives friday",
                "The package arrives Monday.",
                false,
                "Monday",
                Author::Hosted,
            ),
            Err(OutputGuardReason::ChangedContent)
        );
        let prompt = super::super::prompts::build_enhancement_prompt(
            Some("kubectl, Voicetypr"),
            &super::super::prompts::EnhancementOptions::default_for_ai_enabled(true),
            Some("en"),
        ) + super::super::context_reference::CONTEXT_REFERENCE_INSTRUCTIONS;
        assert_eq!(
            super::super::prompts::known_terms(&prompt),
            "kubectl, Voicetypr"
        );
        assert_eq!(
            check_with_terms(
                "The report goes to Alice",
                "The report goes to Bob and Charlie.",
                false,
                "Bob, Charlie",
                Author::Hosted,
            ),
            Err(OutputGuardReason::ChangedContent)
        );
    }

    #[test]
    fn meaning_changes_beside_other_scripts_cues_numbers_and_joins_are_rejected() {
        for (said, written) in [
            (
                "we are meeting Alice in 東京 tomorrow",
                "We are meeting Bob in 東京 tomorrow.",
            ),
            (
                "João vai dizer que Lucas roubou dinheiro",
                "Lucas roubou dinheiro.",
            ),
            ("I ordered 3 boxes", "I ordered three boxes and diamonds."),
            (
                "Camila y Sebastien tenían doscientos libros",
                "Tenían 200 libros.",
            ),
            ("we need Alice sorry Ed tomorrow", "We need tomorrow."),
            (
                "we are a part of the family",
                "We are apart from the family.",
            ),
            ("the order AB123 is ready", "The order CD123 is ready."),
            ("necesito dos paquetes", "Necesito paquetes."),
        ] {
            assert_eq!(
                check(said, written),
                Err(OutputGuardReason::ChangedContent),
                "{said}"
            );
        }
        assert_eq!(
            check("Müller no bebe café", "Müller bebe café."),
            Err(OutputGuardReason::ChangedNegation)
        );
    }

    #[test]
    fn corrections_contractions_and_numbers_written_as_digits_pass() {
        for (said, written) in [
            ("we need Alice sorry Ed", "We need Ed."),
            ("we use Gitlab sorry Chat GPT", "We use ChatGPT."),
            ("vou na terça quer dizer na quarta", "Vou na quarta."),
            ("She'd call tomorrow", "She would call tomorrow."),
            ("I haven't called Alice", "I have not called Alice."),
            ("no dobra, wpisz hasło", "Dobra, wpisz hasło."),
            ("born in the XIX century", "Born in the 19th century."),
            (
                "wir brauchen einundzwanzig Stühle",
                "Wir brauchen 21 Stühle.",
            ),
            (
                "het waren veertigduizend mensen",
                "Het waren 40.000 mensen.",
            ),
            ("nel milleottocento", "Nel 1800."),
            (
                "we are meeting Alice in 東京 tomorrow",
                "We are meeting Alice in 東京 tomorrow.",
            ),
        ] {
            assert!(check(said, written).is_ok(), "{said}");
        }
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
                "call 911 now",
                "Call now.",
                OutputGuardReason::ChangedNumber,
            ),
            (
                "the wait is 5 minutes",
                "The wait is several minutes.",
                OutputGuardReason::ChangedNumber,
            ),
            (
                "call 911 reset the alarm",
                "Call, reset the alarm.",
                OutputGuardReason::ChangedNumber,
            ),
            (
                "schedule 5 IV bags",
                "Schedule IV bags.",
                OutputGuardReason::ChangedNumber,
            ),
            (
                "the invoice is 2,450 euros and due at 5",
                "The invoice is due soon.",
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
            ("i have 3 cats", "I have three cats."),
            ("ich komme um 21 uhr", "Ich komme um einundzwanzig Uhr."),
            ("born in the 19 century", "Born in the XIX century."),
            ("call 911 no wait call me", "Call me."),
            ("it was my 1st day", "It was my first day."),
            ("c'est le 2e étage", "C'est le deuxième étage."),
            (
                "die rechnung kostet 30 euro",
                "Die Rechnung kostet dreißig Euro.",
            ),
            (
                "die rechnung kostet 30 euro",
                "Die Rechnung kostet dreissig Euro.",
            ),
            ("1. apples\n2. pears", "- Apples\n- Pears"),
            ("no dobra wpisz hasło", "Dobra, wpisz hasło."),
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
            check_with_terms(
                "the meeting is on monday and the report is due on friday",
                "Das Treffen ist am Montag und der Bericht ist am Freitag fällig.",
                true,
                "",
                Author::Hosted,
            ),
            Ok(())
        );
    }

    #[test]
    fn a_sentence_end_the_speaker_made_stays_where_it_was() {
        assert_eq!(
            check(
                "Check the boiler. If it reads below one bar top it up.",
                "Check the boiler if it reads below one bar. Top it up.",
            ),
            Err(OutputGuardReason::ChangedSentences)
        );
        assert_eq!(
            check(
                "Check the boiler. if it reads below one bar top it up",
                "Check the boiler if it reads below one bar. Top it up.",
            ),
            Err(OutputGuardReason::ChangedSentences)
        );
        assert_eq!(
            check(
                "check the boiler. if it reads below one bar top it up",
                "Check the boiler if it reads below one bar. Top it up.",
            ),
            Err(OutputGuardReason::ChangedSentences)
        );
        for (input, output) in [
            (
                "Check the boiler. If it reads below one bar, top it up.",
                "Check the boiler. If it reads below one bar, top it up.",
            ),
            ("Er kam. Sie ging.", "Er kam, sie ging."),
            (
                "Plants exhale. That is breathe out.",
                "Plants exhale (that is, breathe out).",
            ),
            (
                "Journalists publish photos, etc. of suspects.",
                "Journalists publish photos etc of suspects.",
            ),
            ("Meet on Monday. No wait. Tuesday.", "Meet on Tuesday."),
        ] {
            assert_eq!(check(input, output), Ok(()), "{output}");
        }
    }

    #[test]
    fn a_new_sentence_end_needs_one_the_speaker_made_or_a_correction() {
        for input in [
            "pick them up on saturday if they are ready the assistant said",
            "send the report to anna then book the room for friday",
            "Send the report to Anna, then book the room for Friday.",
            "Check the boiler. 2. Top it up.",
        ] {
            let output = input
                .replacen(" if", ". If", 1)
                .replacen(" then", ". Then", 1)
                .replacen(",. Then", ". Then", 1)
                .replacen("boiler. 2.", "boiler 2.", 1);
            assert_eq!(
                check(input, &output),
                Err(OutputGuardReason::ChangedSentences),
                "{output}"
            );
        }
        for (input, output) in [
            (
                "meet on monday no wait tuesday then call ben",
                "Meet on Tuesday, then call Ben.",
            ),
            ("thanks see you tomorrow", "Thanks, see you tomorrow."),
            (
                "we meet friday period we agreed",
                "We meet Friday. We agreed.",
            ),
            (
                "shopping list rice lentils and onions",
                "Shopping list:\n- Rice\n- Lentils\n- Onions",
            ),
        ] {
            assert_eq!(check(input, output), Ok(()), "{output}");
        }
    }

    #[test]
    fn a_hosted_model_may_add_sentence_ends_but_not_move_the_speakers() {
        let hosted = |input: &str, output: &str| super::check(input, output, Author::Hosted);
        let long = "we start at nine and anna brings the slides ".repeat(8);
        let split = long.trim_end().replacen("slides we", "slides. We", 3);
        assert_eq!(
            check(&long, &split),
            Err(OutputGuardReason::ChangedSentences)
        );
        assert_eq!(hosted(&long, &split), Ok(()));
        assert_eq!(
            hosted(
                "please find the draft attached let me know if anything needs changing",
                "Please find the draft attached. Let me know if anything needs changing.",
            ),
            Ok(())
        );
        assert_eq!(
            hosted(
                "Check the boiler. If it reads below one bar top it up.",
                "Check the boiler if it reads below one bar. Top it up.",
            ),
            Err(OutputGuardReason::ChangedSentences)
        );
        assert_eq!(
            hosted(
                "my tasks are review the draft test the export and update the notes",
                "My tasks are review, the draft test, the export and update the notes.",
            ),
            Err(OutputGuardReason::ChangedSentences)
        );
    }

    #[test]
    fn hosted_new_sentence_end_is_checked() {
        let hosted = |input: &str, output: &str| super::check(input, output, Author::Hosted);
        assert_eq!(
            hosted(
                "If the build fails, we roll back tonight and tell the team.",
                "If the build fails. We roll back tonight and tell the team.",
            ),
            Err(OutputGuardReason::ChangedSentences)
        );
        assert_eq!(
            hosted(
                "the build failed we roll back tonight",
                "The build failed. We roll back tonight.",
            ),
            Ok(())
        );
    }

    #[test]
    fn hosted_restored_short_word_is_still_accepted() {
        // Deliberately allowed: rejecting added one- and two-letter words cost
        // 8 useful outputs on each of two real-speech banks (DEV 450 and the
        // 419 fresh sentence-start takes) and caught no critical edit that the
        // comma rule above does not already catch (VOIC-34 Part R).
        assert_eq!(
            super::check(
                "Please send it them before the meeting.",
                "Please send it to them before the meeting.",
                Author::Hosted,
            ),
            Ok(())
        );
    }

    #[test]
    fn hosted_period_weakened_to_comma_is_still_accepted() {
        // Deliberately allowed: rejecting a speaker's period turned into a comma
        // cost 4 useful outputs on DEV 450 (fragments merged back into their
        // sentence) and caught no critical edit that the comma rule above does
        // not already catch (VOIC-34 Part R).
        assert_eq!(
            super::check(
                "We agreed on the plan. Because the budget is fixed.",
                "We agreed on the plan, because the budget is fixed.",
                Author::Hosted,
            ),
            Ok(())
        );
    }

    #[test]
    fn list_commas_may_not_regroup_the_items() {
        assert_eq!(
            check(
                "my tasks are review the draft test the export and update the notes",
                "My tasks are review, the draft test, the export and update the notes.",
            ),
            Err(OutputGuardReason::ChangedSentences)
        );
        assert_eq!(
            check(
                "my tasks are review the final release candidate test the export and update the notes",
                "My tasks are review, the final release candidate test, the export and update the notes.",
            ),
            Err(OutputGuardReason::ChangedSentences)
        );
        assert_eq!(
            check(
                "three things fix the header check the footer and remove the banner",
                "Three things fix: the header, check the footer and remove the banner.",
            ),
            Err(OutputGuardReason::ChangedSentences)
        );
        for (input, output) in [
            (
                "my tasks are review the draft test the export and update the notes",
                "My tasks are: review the draft, test the export and update the notes.",
            ),
            (
                "i need a charger a notebook and a pen",
                "I need a charger, a notebook and a pen.",
            ),
            (
                "quick update the export works but search is still broken",
                "Quick update: the export works, but search is still broken.",
            ),
            (
                "in berlin das eine der größten städte deutschlands ist gibt es viele museen und galerien",
                "In Berlin, das eine der größten Städte Deutschlands ist, gibt es viele Museen und Galerien.",
            ),
            (
                "in vielen anderen städten und im rest der welt besonders in polen wurden ähnliche einrichtungen installiert die von menschen gesehen wurden",
                "In vielen anderen Städten und im Rest der Welt, besonders in Polen, wurden ähnliche Einrichtungen installiert, die von Menschen gesehen wurden.",
            ),
        ] {
            assert_eq!(check(input, output), Ok(()), "{output}");
        }
    }

    #[test]
    fn code_switching_survives_and_its_words_are_not_translated() {
        assert_eq!(
            check(
                "the demo went fine pero the export failed",
                "The demo went fine but the export failed.",
            ),
            Err(OutputGuardReason::ChangedLanguage)
        );
        assert_eq!(
            check(
                "el cambio es bueno y el siguiente es malo",
                "El cambio es bueno and el siguiente es malo.",
            ),
            Err(OutputGuardReason::ChangedLanguage)
        );
        assert_eq!(
            check(
                "the demo went fine pero the export failed",
                "The demo went fine, pero the export failed.",
            ),
            Ok(())
        );
    }

    #[test]
    fn small_words_that_carry_meaning_may_not_vanish() {
        for (input, output) in [
            (
                "run rm dash rf on the build folder",
                "Run rm dash on the build folder.",
            ),
            (
                "send the lengthy recap no just the brief recap",
                "Send the brief recap.",
            ),
            (
                "we are missing two invoices from march",
                "There are missing two invoices from March.",
            ),
            (
                "we saw a moose near the cabin",
                "We saw a moise near the cabin.",
            ),
            ("the upload failed", "The upload failed. The upload failed."),
            (
                "run rm-rf on the build folder",
                "Run rm on the build folder.",
            ),
            ("run -rf on the build folder", "Run on the build folder."),
            (
                "just send the lengthy recap no just the brief recap",
                "Just send the brief recap.",
            ),
        ] {
            assert_eq!(
                check(input, output),
                Err(OutputGuardReason::ChangedContent),
                "{output}"
            );
        }
        for (input, output) in [
            (
                "run rm dash rf on the build folder",
                "Run rm dash rf on the build folder.",
            ),
            (
                "send the lengthy recap no just the brief recap",
                "Send just the brief recap.",
            ),
            (
                "just send the lengthy recap no just the brief recap",
                "Send just the brief recap.",
            ),
            (
                "a gente se vê na terça não quer dizer na quarta",
                "A gente se vê na quarta.",
            ),
            (
                "el portero puede abrir a las diez y media no perdón a las ocho y media",
                "El portero puede abrir a las ocho y media.",
            ),
            ("so um the upload failed again", "The upload failed again."),
            (
                "prides have 1 to 3 males and 30 females",
                "Prides have one to three males and thirty females.",
            ),
        ] {
            assert_eq!(check(input, output), Ok(()), "{output}");
        }
    }

    #[test]
    fn long_text_without_a_sentence_end_is_not_polished() {
        let words = |n: usize| vec!["word"; n].join(" ");
        assert!(!long_unpunctuated(&words(LONG_UNPUNCTUATED_WORDS)));
        assert!(long_unpunctuated(&words(LONG_UNPUNCTUATED_WORDS + 1)));
        assert!(!long_unpunctuated(&format!("{}. {}", words(40), words(40))));
        assert!(!long_unpunctuated(&format!(
            "{} 3.5 {}",
            words(30),
            words(20)
        )));
        assert!(long_unpunctuated(&format!(
            "{} stop {}",
            words(40),
            words(40)
        )));
        assert!(!long_unpunctuated(&"don't ".repeat(31)));
    }
}
