//! Conservative no-op detector; uncertainty always runs Polish.
use super::prompts::EnhancementPreset;
use super::repair_cues::{
    contains_any_phrase, has_clause_ending_cancel_that, has_repair_wait, word_tokens,
};
use transcript_text::disfluency::{is_protected_reaction, DisfluencyPolicy, ENGLISH_HESITATIONS};
use transcript_text::InlineEditPhraseKind;

/// Take-backs, hedges and spoken edit commands Polish still has to act on, on
/// top of the inline-edit phrases from `transcript-text`.
/// "No ...", "or rather" and the like are caught by their single words.
const REPAIR_AND_COMMAND_PHRASES: [&str; 14] = [
    "you know",
    "i mean",
    "sort of",
    "kind of",
    // Self-corrections.
    "oh wait",
    "never mind",
    "nevermind",
    "correction",
    "change that",
    "make that",
    "forget that",
    // Spoken edits and breaks the inline editor does not apply itself.
    "delete that",
    "undo that",
    "line break",
];

/// The word count above which a take always runs Polish.
pub(crate) const DEFAULT_MAX_WORDS: usize = 30;

/// Why a take cannot skip Polish. Fixed codes only: a blocker never carries
/// transcript text, so it is safe to count and report.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, serde::Serialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum SkipBlocker {
    NonEnglish,
    UnsupportedPreset,
    Whitespace,
    CasingOrPunctuation,
    WordLimit,
    FillerOrHedgeWord,
    RepairOrCommandPhrase,
    AdjacentRepeat,
}

impl SkipBlocker {
    /// Every blocker, in check order.
    pub(crate) const ALL: [Self; 8] = [
        Self::NonEnglish,
        Self::UnsupportedPreset,
        Self::Whitespace,
        Self::CasingOrPunctuation,
        Self::WordLimit,
        Self::FillerOrHedgeWord,
        Self::RepairOrCommandPhrase,
        Self::AdjacentRepeat,
    ];

    pub(crate) fn code(self) -> &'static str {
        match self {
            Self::NonEnglish => "non_english",
            Self::UnsupportedPreset => "unsupported_preset",
            Self::Whitespace => "whitespace",
            Self::CasingOrPunctuation => "casing_or_punctuation",
            Self::WordLimit => "word_limit",
            Self::FillerOrHedgeWord => "filler_or_hedge_word",
            Self::RepairOrCommandPhrase => "repair_or_command_phrase",
            Self::AdjacentRepeat => "adjacent_repeat",
        }
    }
}

pub fn should_skip(
    input: &str,
    preset: EnhancementPreset,
    transcript_language: Option<&str>,
    disfluency: DisfluencyPolicy,
) -> bool {
    // The word-limit test comes first so a long take is never scanned for
    // repeats on the dictation path.
    input.split_whitespace().count() <= DEFAULT_MAX_WORDS
        && skip_blockers_with_word_limit(
            input,
            preset,
            transcript_language,
            disfluency,
            Some(DEFAULT_MAX_WORDS),
        )
        .is_empty()
}

/// Every check that stops this take from skipping Polish, in check order.
/// `max_words: None` removes the word limit (calibration only).
pub(crate) fn skip_blockers_with_word_limit(
    input: &str,
    preset: EnhancementPreset,
    transcript_language: Option<&str>,
    disfluency: DisfluencyPolicy,
    max_words: Option<usize>,
) -> Vec<SkipBlocker> {
    let mut blockers = Vec::new();
    let english = transcript_language.is_some_and(|language| {
        language
            .trim()
            .split(['-', '_'])
            .next()
            .is_some_and(|base| base.eq_ignore_ascii_case("en"))
    });
    if !english {
        blockers.push(SkipBlocker::NonEnglish);
    }
    if !matches!(
        preset,
        EnhancementPreset::CleanDictation | EnhancementPreset::Message | EnhancementPreset::Notes
    ) {
        blockers.push(SkipBlocker::UnsupportedPreset);
    }
    // Whitespace repair, translation and style reshaping must still run.
    let trimmed = input.trim();
    if trimmed != input || input.contains('\n') || input.contains('\t') || input.contains("  ") {
        blockers.push(SkipBlocker::Whitespace);
    }
    // Judged without outer spacing, which `Whitespace` already reports.
    if !trimmed.chars().next().is_some_and(char::is_uppercase)
        || !trimmed.ends_with(['.', '!', '?'])
    {
        blockers.push(SkipBlocker::CasingOrPunctuation);
    }
    if max_words.is_some_and(|cap| input.split_whitespace().count() > cap) {
        blockers.push(SkipBlocker::WordLimit);
    }
    let lower = input.to_lowercase();
    let words = word_tokens(&lower);
    if words
        .iter()
        .any(|w| disfluency.removes(w) || ["no", "like", "sorry", "rather", "actually"].contains(w))
    {
        blockers.push(SkipBlocker::FillerOrHedgeWord);
    }
    if contains_any_phrase(&words, &REPAIR_AND_COMMAND_PHRASES)
        || InlineEditPhraseKind::all()
            .iter()
            .any(|kind| kind.found_in(&words))
        || has_repair_wait(&lower)
        || has_clause_ending_cancel_that(&lower)
    {
        blockers.push(SkipBlocker::RepairOrCommandPhrase);
    }
    // A repeated reaction ("haha haha"), or a kept hesitation, is meant.
    let meant = |word: &str| {
        is_protected_reaction(word)
            || disfluency == DisfluencyPolicy::Keep && ENGLISH_HESITATIONS.contains(&word)
    };
    if has_adjacent_repeat(&words, meant) {
        blockers.push(SkipBlocker::AdjacentRepeat);
    }
    blockers
}

/// Any n-gram directly followed by itself ("send it send it"), unless every
/// word in it is `meant`. One pass per n-gram length with no re-slicing, so an
/// uncapped take stays cheap even when it repeats meant words throughout.
pub(crate) fn has_adjacent_repeat(words: &[&str], meant: impl Fn(&str) -> bool) -> bool {
    let meant: Vec<bool> = words.iter().map(|word| meant(word)).collect();
    (1..=words.len() / 2).any(|size| {
        // Consecutive positions equal to the one `size` later, and the last
        // position holding a word that is not meant.
        let (mut run, mut unmeant) = (0, None);
        words
            .iter()
            .zip(&words[size..])
            .enumerate()
            .any(|(index, (word, later))| {
                if !meant[index] {
                    unmeant = Some(index);
                }
                run = if word == later { run + 1 } else { 0 };
                run >= size && unmeant.is_some_and(|last| last + size > index)
            })
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    const REMOVE: DisfluencyPolicy = DisfluencyPolicy::RemoveHesitations;

    #[test]
    fn filler_policy_and_reactions_decide_whether_fillers_force_polish() {
        let skip = |input, policy| {
            should_skip(input, EnhancementPreset::CleanDictation, Some("en"), policy)
        };
        for input in [
            "Um, hello.",
            "Uh hello.",
            "Er, hello.",
            "Hello um um there.",
        ] {
            assert!(!skip(input, REMOVE), "{input}");
            assert!(skip(input, DisfluencyPolicy::Keep), "{input}");
        }
        for input in ["Hmm, nice.", "Oh wow.", "Haha haha that works.", "Mm, ah."] {
            assert!(skip(input, REMOVE), "{input}");
            assert!(skip(input, DisfluencyPolicy::Keep), "{input}");
        }
    }
    #[test]
    fn only_english_transcripts_can_skip_polish() {
        for language in [
            None,
            Some(""),
            Some("de"),
            Some("de-AT"),
            Some("fr"),
            Some("es"),
            Some("pl"),
            Some("nl"),
        ] {
            assert!(!should_skip(
                "Ähm, wir kommen.",
                EnhancementPreset::CleanDictation,
                language,
                REMOVE
            ));
            assert!(!should_skip(
                "Ready.",
                EnhancementPreset::CleanDictation,
                language,
                REMOVE
            ));
        }
        for language in ["en", "en-US", "en_GB", " EN "] {
            assert!(should_skip(
                "Ready.",
                EnhancementPreset::CleanDictation,
                Some(language),
                REMOVE
            ));
        }
    }

    #[test]
    fn uncertainty_and_reshaping_run() {
        for input in [
            "um hello.",
            "Hello",
            "hello.",
            "Hello hello.",
            "Send it send it.",
            "Like this.",
            "Tuesday, no wait, Wednesday.",
            "Actually, send it.",
            "I mean send it.",
            "Sort of done.",
            "Hello  there.",
        ] {
            assert!(!should_skip(
                input,
                EnhancementPreset::CleanDictation,
                Some("en"),
                REMOVE
            ));
        }
        for preset in [EnhancementPreset::Writing, EnhancementPreset::Code] {
            assert!(!should_skip("Ready.", preset, Some("en"), REMOVE));
        }
        for preset in [
            EnhancementPreset::CleanDictation,
            EnhancementPreset::Message,
            EnhancementPreset::Notes,
        ] {
            assert!(should_skip("Ready.", preset, Some("en"), REMOVE));
            let thirty = format!(
                "Ready {}.",
                (0..29)
                    .map(|i| format!("word{i}"))
                    .collect::<Vec<_>>()
                    .join(" ")
            );
            assert!(should_skip(&thirty, preset, Some("en"), REMOVE));
            assert!(!should_skip(
                &format!("Ready {thirty}"),
                preset,
                Some("en"),
                REMOVE
            ));
        }
    }

    fn skips(input: &str) -> bool {
        should_skip(input, EnhancementPreset::CleanDictation, Some("en"), REMOVE)
    }

    #[test]
    fn self_corrections_run_polish() {
        for input in [
            "Book the room for Monday. Wait, Tuesday.",
            "Book the room for Monday. Wait Tuesday.",
            "Book it for Monday, wait Tuesday.",
            "Book it for Monday wait, Tuesday.",
            "Book it for Monday — wait — Tuesday.",
            "Wait, send it to Priya.",
            "Oh wait that is the old file.",
            "Send it Monday, never mind, Friday.",
            "Send it Monday. Nevermind.",
            "Send it Monday. Correction, Friday.",
            "Send it Monday, change that to Friday.",
            "Send it Monday, make that Friday.",
            "Send it Monday, or rather Friday.",
            "Send the draft, forget that, send the final.",
        ] {
            assert!(!skips(input), "{input}");
        }
    }

    #[test]
    fn spoken_edits_and_breaks_run_polish() {
        for input in [
            "Thanks for the update new line I will reply tomorrow.",
            "Thanks for the update. New paragraph. More soon.",
            "Thanks for the update, line break, more soon.",
            "Ship it today delete last word tomorrow.",
            "Ship it today. Delete that.",
            "Ship it today. Undo that.",
            "Ship it today, scratch that, tomorrow.",
        ] {
            assert!(!skips(input), "{input}");
        }
    }

    #[test]
    fn repeat_scan_matches_the_window_comparison_it_replaced() {
        const VOCABULARY: [&str; 3] = ["a", "b", "haha"];
        let meant = |word: &str| word == "haha";
        for length in 0..=8_u32 {
            for mut code in 0..3_usize.pow(length) {
                let words: Vec<_> = (0..length)
                    .map(|_| {
                        let word = VOCABULARY[code % 3];
                        code /= 3;
                        word
                    })
                    .collect();
                let naive = (1..=words.len() / 2).any(|size| {
                    words
                        .windows(size * 2)
                        .any(|w| w[..size] == w[size..] && !w.iter().all(|word| meant(word)))
                });
                assert_eq!(has_adjacent_repeat(&words, meant), naive, "{words:?}");
            }
        }
    }

    #[test]
    fn ordinary_wait_still_skips_polish() {
        for input in [
            "Please wait for the build.",
            "I will wait here.",
            "I can't wait.",
            "Wait for the green check.",
            "The waiter is waiting.",
            "We await, as always, the review.",
        ] {
            assert!(skips(input), "{input}");
        }
    }
}
