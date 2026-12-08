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
    /// A word that was said is gone, or a word nobody said was added.
    #[error("changed_content")]
    ChangedContent,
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
    check_with_terms(input, output, translation, "")
}

/// As `check_with_intent`, where Polish may also write a word of
/// `known_terms` (the user's dictionary, the text around the cursor) in place
/// of a misheard word.
pub fn check_with_terms(
    input: &str,
    output: &str,
    translation: bool,
    known_terms: &str,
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
    meaning_changed(input, output, known_terms).map_or(Ok(()), Err)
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

/// The text says a number in words, in a language `leans` accepts, or in
/// Roman numerals of three letters or more ("XIX"; "IV" is also a drip).
fn has_number_word(text: &str, leans: impl Fn(&str) -> bool) -> bool {
    static ROMAN: std::sync::LazyLock<regex::Regex> =
        std::sync::LazyLock::new(|| regex::Regex::new(r"\b[IVXLC]{3,}\b").unwrap());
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
    ROMAN.is_match(text)
        || NUMBER_WORDS
            .iter()
            .zip(LISTS.iter())
            .filter(|((code, _, _), _)| leans(code))
            .any(|(_, (list, endings))| {
                words.iter().any(|word| {
                    list.contains(word)
                        || endings.iter().any(|ending| word.ends_with(ending.as_str()))
                })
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
    ("en", "not never no nothing nobody none cannot don't doesn't didn't isn't aren't wasn't weren't won't can't couldn't shouldn't wouldn't"),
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
    "wait sorry mean actually rather scratch espera digo quer queria dizer czekaj znaczy pardon plutot scusa";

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
                        && BARE_NO.contains(&input[index].as_str())
                        && count(output, &input[index - 1]) < count(input, &input[index - 1])))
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
/// name one.
fn negation_changed(input: &str, output: &str, scores: &[usize]) -> bool {
    static LISTS: std::sync::LazyLock<Vec<BTreeSet<String>>> =
        std::sync::LazyLock::new(|| NEGATIONS.iter().map(|(_, words)| word_set(words)).collect());
    // Text too short to name its language counts the negations of every
    // language, or, when its letters name one, of that language and of each
    // language it has a function word of: "no" negates in "no tengo café" and
    // "do not call Müller", not in Polish "no dobra, wpisz hasło".
    let short = scores.iter().copied().max().unwrap_or(0) < 2;
    let hinted = short_text_hint(input, scores);
    let lists: Vec<&BTreeSet<String>> = NEGATIONS
        .iter()
        .enumerate()
        .filter(|(_, (code, _))| match (short, hinted) {
            (false, _) => leans_to(code, scores, 1),
            (true, None) => true,
            (true, Some(hint)) => {
                *code == hint
                    || FUNCTION_WORDS
                        .iter()
                        .position(|(lang, _)| lang == code)
                        .is_some_and(|index| scores[index] > 0)
            }
        })
        .map(|(index, _)| &LISTS[index])
        .collect();
    let negates = |word: &String| lists.iter().any(|list| list.contains(word));
    let (before, after) = (negation_words(input), negation_words(output));
    let language = language_of(input, scores);
    let said = negation_count(&before, &negates);
    let taken_back = corrections(&before, &after, language)
        .into_iter()
        .filter(|&index| negates(&before[index]))
        .count();
    let kept = negation_count(&after, &negates);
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
fn meaning_changed(input: &str, output: &str, known_terms: &str) -> Option<OutputGuardReason> {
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
}

/// Hesitations as engines write them; a cleanup removes them.
const HESITATIONS: &str =
    "um umm uh uhh erm er hmm mm äh ähm öhm euh heu eh em ehm hum ahn yyy eee";
/// Words that carry no content of their own beyond the function words of
/// FUNCTION_WORDS: pronouns that only point back, auxiliaries, the stems
/// English contractions leave ("don" of "don't"), discourse fillers a cleanup
/// may drop, and the names of marks a cleanup writes as marks ("comma" becomes
/// ","). Modal verbs ("must", "may") and the pronouns that name who ("she",
/// "him") are content.
const NOT_CONTENT: &str = "you your yours we our us they them its me myself mine \
    have had did done does doing being been am \
    let ve re don doesn didn isn aren wasn weren haven hasn hadn \
    just really basically like then well okay yeah hey also very quite \
    comma period dot colon semicolon dash hyphen slash question exclamation mark quote \
    komma punkt doppelpunkt virgule point coma punto virgola ponto vírgula punt przecinek kropka";
/// How far back a correction may take words: "send it to John no actually
/// to Mary" drops "John" five words before the cue.
const TAKEN_BACK_WINDOW: usize = 8;

/// Lowercase words without accents, split at apostrophes ("l'hôpital" is
/// "l" and "hopital"), with "No." before a number read as "number" and
/// English contractions read out ("can't" is "can not", "won't" is "will
/// not", "I'll" is "I will").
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

/// The input is written in a script without spaces between words (Chinese,
/// Japanese, Thai, Lao, Khmer, Burmese), where words cannot be told apart.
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

/// A word that carries what was said: three letters or more (an identifier
/// such as "abc123" counts its letters) and not a function word of a known
/// language, a hesitation, a correction cue or a negation (negation_changed
/// counts those, so "do not" and "don't" agree). Numbers in words are content.
fn is_content(word: &str) -> bool {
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
    word.chars().filter(|c| c.is_alphabetic()).count() >= 3
        && !SKIP.contains(&word.replace('ß', "ss"))
        && !SKIP.contains(word)
}

/// Two or three neighbouring words may be one written word ("chat gpt" and
/// "chatgpt", "can not" and "cannot", "to do" and "todo"), unless a function
/// word is glued to a content word ("the rapist" is not "therapist").
fn joinable(words: &[String]) -> bool {
    static FUNCTION: std::sync::LazyLock<BTreeSet<String>> = std::sync::LazyLock::new(|| {
        let negations: BTreeSet<String> = NEGATIONS
            .iter()
            .flat_map(|(_, words)| plain_words(words))
            .collect();
        FUNCTION_WORDS
            .iter()
            .flat_map(|(_, words)| plain_words(words))
            .filter(|word| word.chars().count() >= 2 && !negations.contains(word))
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
fn stretches(positions: &[usize], words: &[String]) -> Vec<usize> {
    let mut lengths: Vec<usize> = Vec::new();
    for (n, &position) in positions.iter().enumerate() {
        let joins = n > 0
            && !words[positions[n - 1] + 1..position]
                .iter()
                .any(|w| is_content(w));
        match lengths.last_mut() {
            Some(length) if joins => *length += 1,
            _ => lengths.push(1),
        }
    }
    lengths
}

/// Every content word that was said survives, unless the speaker took it
/// back (up to a few words before "no wait", "sorry", "nein"..., when what
/// they said instead survives), and every content word of the output was
/// said: it is in the input, or it is a known term (the user's dictionary,
/// the text around the cursor) written in place of one stretch of up to three
/// misheard words. A misheard word is put right only from the known terms:
/// letter similarity cannot tell "summarise" put right as "summarize" from
/// "Christina" changed to "Christine" (both 0.89; MOI-1319). Numbers in words
/// may become digits and digits words ("21" as "einundzwanzig", "19" as
/// "XIX", two words per number). Negations are counted by negation_changed.
/// A whole switch of function words reads as a changed language. Scripts
/// without spaces are not checked: their words cannot be told apart.
fn content_changed(
    input: &str,
    output: &str,
    language: &str,
    known_terms: &str,
) -> Option<OutputGuardReason> {
    static CUES: std::sync::LazyLock<BTreeSet<String>> =
        std::sync::LazyLock::new(|| word_set(CORRECTION_CUES));
    if unspaced_script(input) {
        return None;
    }
    let (before, after) = (content_tokens(input), content_tokens(output));
    let (said, written) = (WordIndex::new(&before), WordIndex::new(&after));
    let has_digit = |word: &String| word.chars().any(|c| c.is_ascii_digit());
    let survives =
        |word: &String| (is_content(word) || has_digit(word)) && written.words.contains(word);
    let markers: Vec<usize> = corrections(&before, &after, language)
        .into_iter()
        .chain((0..before.len()).filter(|&i| CUES.contains(&before[i])))
        .filter(|&m| before[m + 1..].iter().take(TAKEN_BACK_WINDOW).any(survives))
        .collect();
    let taken_back = |i: usize| {
        markers
            .iter()
            .any(|&m| i <= m && i + TAKEN_BACK_WINDOW >= m)
    };
    let digits = |words: &[String]| words.iter().filter(|w| has_digit(w)).count();
    let wrote_digits = digits(&after) > digits(&before);
    let spelled_out = digits(&before).saturating_sub(digits(&after)) * 2;
    let lost: Vec<usize> = (0..before.len())
        .filter(|&i| is_content(&before[i]) && !taken_back(i) && !found_in(&before, i, &written))
        .filter(|&i| !(wrote_digits && is_number_word(&before[i])))
        .collect();
    let terms = WordIndex::new(&content_tokens(known_terms));
    let (from_terms, new_words): (Vec<usize>, Vec<usize>) = (0..after.len())
        .filter(|&j| is_content(&after[j]) && !found_in(&after, j, &said))
        .partition(|&j| found_in(&after, j, &terms));
    let added = new_words
        .iter()
        .filter(|&&j| !(spelled_out > 0 && is_number_word(&after[j])))
        .count();
    let misheard = stretches(&lost, &before);
    if added <= spelled_out
        && misheard.len() == stretches(&from_terms, &after).len()
        && misheard.iter().all(|&length| length <= 3)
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
        assert!(check_with_terms(said, fixed, false, "kubectl, Voicetypr").is_ok());
        assert_eq!(
            check_with_terms(
                "call me tomorrow",
                "Call me tomorrow, Voicetypr.",
                false,
                "Voicetypr"
            ),
            Err(OutputGuardReason::ChangedContent)
        );
        assert_eq!(
            check_with_terms(
                "the package for alice arrives friday",
                "The package arrives Monday.",
                false,
                "Monday"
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
            check_with_intent(
                "the meeting is on monday and the report is due on friday",
                "Das Treffen ist am Montag und der Bericht ist am Freitag fällig.",
                true
            ),
            Ok(())
        );
    }
}
