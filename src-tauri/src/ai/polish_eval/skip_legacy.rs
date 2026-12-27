//! `baseline_skip_rs`: a frozen copy of the `ai::skip` rules, so the scoreboard
//! still compares before and after once production changes. Do not edit it to
//! follow production. The shared take-back helpers are not copied.
use crate::ai::{
    prompts::EnhancementPreset,
    repair_cues::{
        contains_any_phrase, has_clause_ending_cancel_that, has_repair_wait, word_tokens,
    },
    skip::{has_adjacent_repeat, SkipBlocker},
};
use transcript_text::disfluency::{is_protected_reaction, DisfluencyPolicy, ENGLISH_HESITATIONS};
use transcript_text::InlineEditPhraseKind;

pub(super) const MAX_WORDS: usize = 30;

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

pub(super) fn should_skip(input: &str, preset: EnhancementPreset, language: Option<&str>) -> bool {
    input.split_whitespace().count() <= MAX_WORDS
        && blockers(
            input,
            preset,
            language,
            super::skip_score::POLICY,
            Some(MAX_WORDS),
        )
        .is_empty()
}

pub(super) fn blockers(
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
