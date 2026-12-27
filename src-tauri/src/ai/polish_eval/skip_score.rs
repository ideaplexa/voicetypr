//! Offline shadow benchmark of skip policies against `safe_to_skip` labels.
//! Nothing here affects the app; `skip_report` loads the rows and writes reports.
use super::skip_legacy;
use crate::ai::{
    polish_score::GoldenCase,
    prompts::EnhancementPreset,
    repair_cues::{contains_any_phrase, whole_matches, word_tokens},
    skip::{self, SkipBlocker},
};
use serde::Serialize;
use std::collections::BTreeMap;
use transcript_text::disfluency::DisfluencyPolicy;

/// Takes are scored with "Remove filler words" on, the app's default.
pub(super) const POLICY: DisfluencyPolicy = DisfluencyPolicy::RemoveHesitations;

pub(super) type Decider = fn(&str, EnhancementPreset, Option<&str>) -> bool;
pub(super) const DECIDERS: [(&str, Decider); 2] = [
    ("baseline_skip_rs", skip_legacy::should_skip),
    ("candidate_lexical_shadow", candidate),
];

fn base_language(language: &str) -> String {
    language
        .trim()
        .split(['-', '_'])
        .next()
        .unwrap_or_default()
        .to_ascii_lowercase()
}

/// Words production always sends to Polish that the candidate allows mid-clause.
const BENIGN_INLINE: [&str; 5] = ["no", "like", "sorry", "rather", "actually"];

/// Unpunctuated take-backs that production catches only through a benign word.
const CANDIDATE_TAKE_BACKS: [&str; 5] = [
    "i meant",
    "no wait",
    "wait no",
    "or rather",
    "actually make",
];

/// A benign word is ordinary only with a plain word on both sides. Leading,
/// trailing or set apart by punctuation, it is shaped like a correction.
fn has_correction_shaped_word(lower: &str) -> bool {
    BENIGN_INLINE.iter().any(|word| {
        whole_matches(lower, word).any(|(before, after)| {
            !(before.trim_end().ends_with(char::is_alphanumeric)
                && after.trim_start().starts_with(char::is_alphanumeric))
        })
    })
}

/// Experimental, English only: the production checks with two relaxations, no
/// word cap and benign words inside a clause. It only ever adds guards beyond
/// that. Other languages wait for per-language labels.
fn candidate(input: &str, preset: EnhancementPreset, language: Option<&str>) -> bool {
    if skip::skip_blockers_with_word_limit(input, preset, language, POLICY, None)
        .iter()
        .any(|&blocker| blocker != SkipBlocker::FillerOrHedgeWord)
    {
        return false;
    }
    // Every later sentence starts capitalized too.
    let lowercase_start = |sentence: &str| {
        sentence
            .chars()
            .find(|c| c.is_alphabetic())
            .is_some_and(char::is_lowercase)
    };
    if [". ", "! ", "? "]
        .iter()
        .any(|end| input.split(end).any(lowercase_start))
    {
        return false;
    }
    let lower = input.to_lowercase();
    let words = word_tokens(&lower);
    !words.iter().any(|word| POLICY.removes(word))
        && !has_correction_shaped_word(&lower)
        && !contains_any_phrase(&words, &CANDIDATE_TAKE_BACKS)
}

#[derive(Default, Serialize)]
pub(super) struct Matrix {
    pub(super) labeled_count: usize,
    pub(super) tp: usize,
    pub(super) fp: usize,
    pub(super) tn: usize,
    pub(super) fn_count: usize,
    pub(super) skip_precision: Option<f64>,
    pub(super) skip_recall: Option<f64>,
    pub(super) false_skip_rate: Option<f64>,
}
impl Matrix {
    fn add(&mut self, safe: bool, skipped: bool) {
        *match (skipped, safe) {
            (true, true) => &mut self.tp,
            (true, false) => &mut self.fp,
            (false, false) => &mut self.tn,
            (false, true) => &mut self.fn_count,
        } += 1;
        self.labeled_count += 1;
        let ratio = |n: usize, d: usize| (d > 0).then(|| n as f64 / d as f64);
        self.skip_precision = ratio(self.tp, self.tp + self.fp);
        self.skip_recall = ratio(self.tp, self.tp + self.fn_count);
        self.false_skip_rate = ratio(self.fp, self.fp + self.tn);
    }
}

#[derive(Serialize)]
pub(super) struct PolicyScore {
    pub(super) policy: &'static str,
    pub(super) overall: Matrix,
    pub(super) per_language: BTreeMap<String, Matrix>,
    pub(super) false_skip_ids: Vec<String>,
    pub(super) missed_skip_ids: Vec<String>,
}

#[derive(Serialize)]
pub(super) struct Report {
    pub(super) case_count: usize,
    pub(super) unlabeled_count: usize,
    /// Labelled cases whose style never calls Polish: not a skip decision.
    pub(super) polish_disabled_count: usize,
    pub(super) policies: Vec<PolicyScore>,
}

/// Only a language-shaped code becomes a report key, never free text.
fn language_key(language: Option<&str>) -> String {
    match language.map(base_language) {
        None => "unknown".into(),
        Some(code) if code.is_empty() => "unknown".into(),
        Some(code)
            if matches!(code.len(), 2 | 3) && code.bytes().all(|b| b.is_ascii_lowercase()) =>
        {
            code
        }
        Some(_) => "other".into(),
    }
}

pub(super) fn evaluate(golden: &[GoldenCase]) -> Report {
    let labeled: Vec<_> = golden
        .iter()
        .filter_map(|case| case.safe_to_skip.map(|safe| (case, safe)))
        .collect();
    let (enabled, disabled): (Vec<_>, Vec<_>) = labeled
        .iter()
        .copied()
        .partition(|(case, _)| case.style.preset().requires_ai_formatting());
    let policies = DECIDERS
        .iter()
        .map(|&(policy, decide)| {
            let mut score = PolicyScore {
                policy,
                overall: Matrix::default(),
                per_language: BTreeMap::new(),
                false_skip_ids: Vec::new(),
                missed_skip_ids: Vec::new(),
            };
            for &(case, safe) in &enabled {
                let language = case.language.as_deref();
                let skipped = decide(&case.input, case.style.preset(), language);
                score.overall.add(safe, skipped);
                score
                    .per_language
                    .entry(language_key(language))
                    .or_default()
                    .add(safe, skipped);
                if skipped && !safe {
                    score.false_skip_ids.push(case.id.clone());
                } else if !skipped && safe {
                    score.missed_skip_ids.push(case.id.clone());
                }
            }
            score
        })
        .collect();
    Report {
        case_count: golden.len(),
        unlabeled_count: golden.len() - labeled.len(),
        polish_disabled_count: disabled.len(),
        policies,
    }
}

#[cfg(test)]
#[path = "../polish_skip_score_tests.rs"]
mod tests;
