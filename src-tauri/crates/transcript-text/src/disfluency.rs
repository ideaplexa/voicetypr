//! One disfluency policy and lexicon for the local formatter, the Polish
//! prompts, the skip detector and the Clean Dictation contract.

/// What the "Remove filler words" setting asks every cleanup stage to do.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum DisfluencyPolicy {
    Keep,
    #[default]
    RemoveHesitations,
}

impl DisfluencyPolicy {
    pub fn from_remove_fillers(remove_fillers: bool) -> Self {
        if remove_fillers {
            Self::RemoveHesitations
        } else {
            Self::Keep
        }
    }

    /// True when `word` (lowercase) is a hesitation this policy removes.
    pub fn removes(self, word: &str) -> bool {
        self == Self::RemoveHesitations && ENGLISH_HESITATIONS.contains(&word)
    }
}

/// English sounds that carry nothing: the only words filler removal may drop.
pub const ENGLISH_HESITATIONS: &[&str] = &["um", "umm", "uh", "uhh", "erm", "er"];

/// Sounds the speaker means. No policy removes them.
pub const PROTECTED_REACTIONS: &[&str] = &["ah", "lol", "mhm", "oh", "ugh", "wow"];

/// True for a reaction or laughter ("haha", "hehehe", "hmm", "mm", "oh").
pub fn is_protected_reaction(word: &str) -> bool {
    let word = word.to_lowercase();
    let laughter = |syllable: &str| {
        word.len() >= 2 * syllable.len() && word.trim_start_matches(syllable).is_empty()
    };
    let hum = |prefix: &str| {
        word.strip_prefix(prefix)
            .is_some_and(|rest| rest.bytes().all(|byte| byte == b'm'))
    };
    PROTECTED_REACTIONS.contains(&word.as_str())
        || laughter("ha")
        || laughter("he")
        || hum("hm")
        || hum("mm")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_remove_policy_drops_hesitations() {
        for word in ENGLISH_HESITATIONS {
            assert!(DisfluencyPolicy::RemoveHesitations.removes(word), "{word}");
            assert!(!DisfluencyPolicy::Keep.removes(word), "{word}");
        }
        assert!(DisfluencyPolicy::from_remove_fillers(true).removes("er"));
        assert!(!DisfluencyPolicy::from_remove_fillers(false).removes("er"));
    }

    #[test]
    fn reactions_and_laughter_are_never_removed() {
        for word in [
            "haha", "Hahaha", "hehe", "hmm", "hmmm", "mm", "mmm", "mhm", "oh", "wow", "lol",
        ] {
            assert!(is_protected_reaction(word), "{word}");
            assert!(
                !DisfluencyPolicy::RemoveHesitations.removes(&word.to_lowercase()),
                "{word}"
            );
        }
        for word in ["ha", "he", "hm1", "um", "er", "the", "home"] {
            assert!(!is_protected_reaction(word), "{word}");
        }
    }
}
