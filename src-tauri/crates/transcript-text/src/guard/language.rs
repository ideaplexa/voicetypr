//! Function-word scoring and conservative language-switch detection.
use std::collections::BTreeSet;

/// Lowercase words without accents or apostrophes: "Don't" is "dont", "não" is "nao".
pub(super) fn plain_words(text: &str) -> Vec<String> {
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

/// The languages the input leans to: at least half the lead's function
/// words, or every language when the lead has fewer than `min_lead`. Close
/// languages (Spanish and Portuguese, German and Dutch) trade the lead on
/// short text.
pub(super) fn leans_to(code: &str, scores: &[usize], min_lead: usize) -> bool {
    let lead = scores.iter().copied().max().unwrap_or(0);
    let score = FUNCTION_WORDS
        .iter()
        .position(|(lang, _)| *lang == code)
        .map_or(0, |index| scores[index]);
    lead < min_lead || score * 2 >= lead
}

/// Text too short for its function words to name a language (fewer than two)
/// may still show it in its letters: "ł" is Polish, "ñ" Spanish, "ã"
/// Portuguese, "ß" German. "no quiero ir mañana" is Spanish, so its "no"
/// negates; "no dobra, wpisz hasło" is Polish, where "no" is a filler.
pub(super) fn short_text_hint(text: &str, scores: &[usize]) -> Option<&'static str> {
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
pub(super) fn language_of(text: &str, scores: &[usize]) -> &'static str {
    short_text_hint(text, scores)
        .or_else(|| leading_language(scores).map(|index| FUNCTION_WORDS[index].0))
        .unwrap_or("")
}

/// The most frequent words of each language the replay covers.
pub(super) const FUNCTION_WORDS: &[(&str, &str)] = &[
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
pub(super) fn language_scores(text: &str) -> Vec<usize> {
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
pub(super) fn leading_language(scores: &[usize]) -> Option<usize> {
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
pub(super) fn switched_language(own: usize, input: &str, output: &str) -> bool {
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
