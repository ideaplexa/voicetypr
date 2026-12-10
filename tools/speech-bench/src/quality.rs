//! Word errors, with the normalisation of VOIC-41 `score_pair.py`:
//! NFKC, lowercase, punctuation and symbols (except `'`) to spaces, drop `'`,
//! split on whitespace; Levenshtein distance over words.

use unicode_general_category::{get_general_category, GeneralCategory as G};
use unicode_normalization::UnicodeNormalization;

fn punctuation_or_symbol(c: char) -> bool {
    matches!(
        get_general_category(c),
        G::ConnectorPunctuation
            | G::DashPunctuation
            | G::OpenPunctuation
            | G::ClosePunctuation
            | G::InitialPunctuation
            | G::FinalPunctuation
            | G::OtherPunctuation
            | G::MathSymbol
            | G::CurrencySymbol
            | G::ModifierSymbol
            | G::OtherSymbol
    )
}

pub fn normalize(text: &str) -> Vec<String> {
    let lowered = text.nfkc().collect::<String>().to_lowercase();
    let spaced: String = lowered
        .chars()
        .filter(|&c| c != '\'')
        .map(|c| if punctuation_or_symbol(c) { ' ' } else { c })
        .collect();
    spaced
        .split(|c: char| c.is_whitespace() || ('\u{1c}'..='\u{1f}').contains(&c))
        .filter(|s| !s.is_empty())
        .map(str::to_owned)
        .collect()
}

pub fn word_errors(reference: &[String], hypothesis: &[String]) -> u32 {
    let mut previous: Vec<u32> = (0..=hypothesis.len() as u32).collect();
    for (i, r) in reference.iter().enumerate() {
        let mut current = Vec::with_capacity(previous.len());
        current.push(i as u32 + 1);
        for (j, h) in hypothesis.iter().enumerate() {
            let substitution = previous[j] + u32::from(r != h);
            current.push((previous[j + 1] + 1).min(current[j] + 1).min(substitution));
        }
        previous = current;
    }
    previous[hypothesis.len()]
}

#[cfg(test)]
mod tests {
    use super::*;

    fn words(s: &str) -> Vec<String> {
        normalize(s)
    }

    #[test]
    fn apostrophes_join_and_punctuation_splits() {
        assert_eq!(words("Don't stop—now!"), ["dont", "stop", "now"]);
        assert_eq!(words("ＡＢＣ ½"), ["abc", "1", "2"]);
        assert_eq!(words("  "), Vec::<String>::new());
        assert_eq!(
            words("a\u{1c}b\u{1d}c\u{1e}d\u{1f}e"),
            ["a", "b", "c", "d", "e"]
        );
    }

    #[test]
    fn edit_distance_counts_words() {
        assert_eq!(word_errors(&words("a b c"), &words("a x c d")), 2);
        assert_eq!(word_errors(&words(""), &words("a b")), 2);
        assert_eq!(word_errors(&words("a b"), &words("")), 2);
        assert_eq!(word_errors(&words("same words"), &words("Same, words.")), 0);
    }

    /// Vectors produced by `tests/gen_norm_vectors.py` with CPython's `score_pair.py` rule.
    #[test]
    fn matches_python_reference_vectors() {
        let vectors: Vec<(String, Vec<String>)> =
            serde_json::from_str(include_str!("../tests/norm_vectors.json")).unwrap();
        assert!(vectors.len() > 100);
        for (input, expected) in vectors {
            assert_eq!(
                normalize(&input),
                expected,
                "vector {:?}",
                input.escape_unicode().to_string()
            );
        }
    }
}
