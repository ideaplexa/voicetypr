//! Conservative no-op detector; uncertainty always runs Polish.
use super::prompts::EnhancementPreset;
use transcript_text::disfluency::{is_protected_reaction, DisfluencyPolicy, ENGLISH_HESITATIONS};

/// Take-backs, hedges and spoken edit commands Polish still has to act on.
/// "No ...", "or rather" and the like are caught by their single words.
const REPAIR_AND_COMMAND_PHRASES: [&str; 18] = [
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
    // Spoken edits and breaks, including the shipped voice command phrases.
    "scratch that",
    "delete that",
    "delete last word",
    "undo that",
    "new line",
    "new paragraph",
    "line break",
];

/// "wait" is also an ordinary verb ("I will wait here."), so it is a take-back
/// only when punctuation sets it apart: after any mark ("Monday. Wait Tuesday")
/// or before a pause ("Monday wait, Tuesday").
fn has_repair_wait(lower: &str) -> bool {
    lower.match_indices("wait").any(|(start, word)| {
        let before = &lower[..start];
        let after = &lower[start + word.len()..];
        let part_of_word = |c: char| c.is_alphanumeric() || c == '_';
        !before.ends_with(part_of_word)
            && !after.starts_with(part_of_word)
            && (before
                .trim_end()
                .ends_with(['.', '!', '?', ',', ';', ':', '-', '–', '—', '…'])
                || after
                    .trim_start()
                    .starts_with([',', ';', ':', '–', '—', '…']))
    })
}

pub fn should_skip(
    input: &str,
    preset: EnhancementPreset,
    transcript_language: Option<&str>,
    disfluency: DisfluencyPolicy,
) -> bool {
    let english = transcript_language.is_some_and(|language| {
        language
            .trim()
            .split(['-', '_'])
            .next()
            .is_some_and(|base| base.eq_ignore_ascii_case("en"))
    });
    if !english {
        return false;
    }
    if !matches!(
        preset,
        EnhancementPreset::CleanDictation | EnhancementPreset::Message | EnhancementPreset::Notes
    ) {
        return false;
    }
    // Whitespace repair, translation and style reshaping must still run.
    if input.trim() != input
        || input.contains('\n')
        || input.contains('\t')
        || input.contains("  ")
        || !input.chars().next().is_some_and(char::is_uppercase)
        || !input.ends_with(['.', '!', '?'])
        || input.split_whitespace().count() > 30
    {
        return false;
    }
    let lower = input.to_lowercase();
    let words: Vec<_> = lower
        .split(|c: char| !c.is_alphanumeric() && c != '_')
        .filter(|w| !w.is_empty())
        .collect();
    if words
        .iter()
        .any(|w| disfluency.removes(w) || ["no", "like", "sorry", "rather", "actually"].contains(w))
    {
        return false;
    }
    for marker in REPAIR_AND_COMMAND_PHRASES {
        let tokens: Vec<_> = marker.split_whitespace().collect();
        if words.windows(tokens.len()).any(|w| w == tokens) {
            return false;
        }
    }
    if has_repair_wait(&lower) {
        return false;
    }
    // All adjacent repeated n-grams, including single words and punctuation variants.
    for size in 1..=words.len() / 2 {
        // A repeated reaction ("haha haha"), or a kept hesitation, is meant.
        let meant = |word: &&str| {
            is_protected_reaction(word)
                || disfluency == DisfluencyPolicy::Keep && ENGLISH_HESITATIONS.contains(word)
        };
        if words
            .windows(size * 2)
            .any(|w| w[..size] == w[size..] && !w.iter().all(meant))
        {
            return false;
        }
    }
    true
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
