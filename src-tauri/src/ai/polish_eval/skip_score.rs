//! Offline shadow benchmark of skip policies against `safe_to_skip` labels.
//! Nothing here affects the app; reports carry counts and case ids only.
use crate::ai::{polish_score::GoldenCase, prompts::EnhancementPreset, skip};
use serde::Serialize;
use std::{collections::BTreeMap, fs, path::Path};
use transcript_text::disfluency::{is_protected_reaction, DisfluencyPolicy};

/// Takes are scored with "Remove filler words" on, the app's default.
const POLICY: DisfluencyPolicy = DisfluencyPolicy::RemoveHesitations;

type Decider = fn(&str, EnhancementPreset, Option<&str>) -> bool;
const DECIDERS: [(&str, Decider); 2] = [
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
struct Matrix {
    labeled_count: usize,
    tp: usize,
    fp: usize,
    tn: usize,
    fn_count: usize,
    skip_precision: Option<f64>,
    skip_recall: Option<f64>,
    false_skip_rate: Option<f64>,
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
struct PolicyScore {
    policy: &'static str,
    overall: Matrix,
    per_language: BTreeMap<String, Matrix>,
    false_skip_ids: Vec<String>,
    missed_skip_ids: Vec<String>,
}

#[derive(Serialize)]
struct Report {
    case_count: usize,
    unlabeled_count: usize,
    /// Labelled cases whose style never calls Polish: not a skip decision.
    polish_disabled_count: usize,
    policies: Vec<PolicyScore>,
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

fn evaluate(golden: &[GoldenCase]) -> Report {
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

fn markdown(report: &Report) -> String {
    let percent = |rate: Option<f64>| {
        rate.map(|r| format!("{:.1}%", r * 100.0))
            .unwrap_or_else(|| "N/A".into())
    };
    let mut md = format!(
        "# Polish skip shadow\n\nCases {}, unlabelled {}, Polish disabled {}.\n\n| Policy | Language | Labelled | TP | FP | TN | FN | Precision | Recall | False skip |\n|---|---|---:|---:|---:|---:|---:|---:|---:|---:|\n",
        report.case_count, report.unlabeled_count, report.polish_disabled_count
    );
    for score in &report.policies {
        let rows = std::iter::once(("all", &score.overall))
            .chain(score.per_language.iter().map(|(l, m)| (l.as_str(), m)));
        for (language, m) in rows {
            md.push_str(&format!(
                "| {} | {language} | {} | {} | {} | {} | {} | {} | {} | {} |\n",
                score.policy,
                m.labeled_count,
                m.tp,
                m.fp,
                m.tn,
                m.fn_count,
                percent(m.skip_precision),
                percent(m.skip_recall),
                percent(m.false_skip_rate)
            ));
        }
    }
    for score in &report.policies {
        md.push_str(&format!(
            "\n## {}\n\nFalse skips: {}\n\nMissed skips: {}\n",
            score.policy,
            score.false_skip_ids.join(", "),
            score.missed_skip_ids.join(", ")
        ));
    }
    md
}

pub(super) fn write_report(out: &Path, golden: &[GoldenCase]) -> super::EvalResult<()> {
    let report = evaluate(golden);
    fs::create_dir_all(out).map_err(|_| "Cannot create scorecard directory")?;
    fs::write(
        out.join("skip-shadow.json"),
        serde_json::to_vec_pretty(&report)?,
    )
    .map_err(|_| "Cannot write skip report JSON")?;
    fs::write(out.join("skip-shadow.md"), markdown(&report))
        .map_err(|_| "Cannot write skip report Markdown")?;
    Ok(())
}

#[cfg(test)]
#[path = "../polish_skip_score_tests.rs"]
mod tests;
