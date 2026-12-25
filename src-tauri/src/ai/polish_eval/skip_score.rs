//! Offline shadow benchmark of skip policies against `safe_to_skip` labels.
//! Nothing here affects the app; `skip_report` loads the rows and writes reports.
use crate::ai::{polish_score::GoldenCase, prompts::EnhancementPreset, skip};
use serde::Serialize;
use std::collections::BTreeMap;
use transcript_text::disfluency::{is_protected_reaction, DisfluencyPolicy};

/// Takes are scored with "Remove filler words" on, the app's default.
pub(super) const POLICY: DisfluencyPolicy = DisfluencyPolicy::RemoveHesitations;

pub(super) type Decider = fn(&str, EnhancementPreset, Option<&str>) -> bool;
pub(super) const DECIDERS: [(&str, Decider); 2] = [
    ("baseline_skip_rs", baseline),
    ("candidate_lexical_shadow", candidate),
];

fn baseline(input: &str, preset: EnhancementPreset, language: Option<&str>) -> bool {
    skip::should_skip(input, preset, language, POLICY)
}

fn base_language(language: &str) -> String {
    language
        .trim()
        .split(['-', '_'])
        .next()
        .unwrap_or_default()
        .to_ascii_lowercase()
}

/// Hesitations and take-backs per language. Substring matches err towards
/// running Polish.
fn markers(language: &str) -> Option<&'static [&'static str]> {
    Some(match language {
        "en" => &[
            "you know",
            "i mean",
            "i meant",
            "sort of",
            "kind of",
            "no wait",
            "wait no",
            ", no,",
            ", no ",
            "scratch that",
            "new line",
            "new paragraph",
            "make that",
            "actually make",
            "actually, make",
            "or rather",
            ", rather,",
            ", like,",
            ", sorry,",
        ],
        "es" => &["eh ", "ehm", "em ", "o sea", "no, mejor"],
        "fr" => &["euh", "heu ", "non, plutôt", "enfin non"],
        "de" => &["äh", "öhm", "ich meine", "nein, "],
        "ja" => &["えっと", "えーと", "えー、", "あのー", "じゃなくて"],
        "hi" => &["उम", "अं,", "नहीं, "],
        "bn" => &["উম", "আমম", "না, "],
        _ => return None,
    })
}

/// Experimental: no word cap, other languages, and benign "no", "like",
/// "sorry", "rather" and "actually" only count inside a take-back phrase.
fn candidate(input: &str, preset: EnhancementPreset, language: Option<&str>) -> bool {
    let Some(language) = language.map(base_language) else {
        return false;
    };
    let Some(markers) = markers(&language) else {
        return false;
    };
    if !matches!(
        preset,
        EnhancementPreset::CleanDictation | EnhancementPreset::Message | EnhancementPreset::Notes
    ) || input.trim() != input
        || input.contains(['\n', '\t'])
        || input.contains("  ")
        || !input.ends_with(['.', '!', '?', '。', '！', '？', '।'])
    {
        return false;
    }
    // Every sentence starts capitalized, in scripts that have case.
    let lowercase_start = |sentence: &str| {
        sentence
            .chars()
            .find(|c| c.is_alphabetic())
            .is_some_and(char::is_lowercase)
    };
    if lowercase_start(input)
        || [". ", "! ", "? "]
            .iter()
            .any(|end| input.split(end).any(lowercase_start))
    {
        return false;
    }
    let lower = input.to_lowercase();
    if markers.iter().any(|marker| lower.contains(marker)) {
        return false;
    }
    // Split on spacing and punctuation only: combining vowel signs stay in words.
    let words: Vec<_> = lower
        .split(|c: char| c.is_whitespace() || ".,!?;:。、！？।\"()".contains(c))
        .filter(|w| !w.is_empty())
        .collect();
    if language == "en" && words.iter().any(|w| POLICY.removes(w)) {
        return false;
    }
    !(1..=words.len() / 2).any(|size| {
        words
            .windows(size * 2)
            .any(|w| w[..size] == w[size..] && !w.iter().all(|w| is_protected_reaction(w)))
    })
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
