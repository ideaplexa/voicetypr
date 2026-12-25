//! `--skip-shadow` calibration: why takes miss the skip, what other word limits
//! would change, and the scoreboard. Accepts golden cases and unlabelled replay
//! rows. Reports carry counts only, plus case ids for labelled cases: never
//! text, input paths or anything from an unlabelled row but its counts.
mod load;
mod render;

use self::{load::load, render::scoreboard};
use super::{
    after_format,
    skip_score::{self, DECIDERS, POLICY},
    weak_labels::WeakLabels,
};
use crate::ai::{
    polish_cli::Style,
    polish_score::GoldenCase,
    skip::{skip_blockers_with_word_limit, SkipBlocker, DEFAULT_MAX_WORDS},
};
use serde::{Deserialize, Serialize};
use std::{fmt::Write as _, fs, path::Path};

const WORD_LIMITS: [Option<usize>; 4] = [Some(DEFAULT_MAX_WORDS), Some(60), Some(100), None];
/// Upper word count of each bucket; the last is open-ended.
const BUCKETS: [(&str, usize); 6] = [
    ("0", 0),
    ("1-10", 10),
    ("11-30", 30),
    ("31-60", 60),
    ("61-100", 100),
    ("101+", usize::MAX),
];
/// A real-speech row with no labels. Other fields, ids included, are dropped.
#[derive(Deserialize)]
struct ReplayRow {
    #[serde(alias = "text", alias = "transcript", alias = "recognized_text")]
    input: String,
    language: Option<String>,
    style: Option<Style>,
    /// Only read by `--after-format`.
    engine: Option<String>,
}

/// Replay rows left out of every count.
#[derive(Clone, Copy, Default, Serialize)]
struct SkippedRows {
    /// The text was exactly `""`.
    skipped_empty_rows: usize,
    /// The recognizer reported an error and no text.
    skipped_error_rows: usize,
}

struct Rows {
    golden: Vec<GoldenCase>,
    replay: Vec<ReplayRow>,
    skipped: SkippedRows,
}

/// One take as the skip decision sees it.
#[derive(Clone, Copy)]
struct Take<'a> {
    input: &'a str,
    style: Style,
    language: Option<&'a str>,
    engine: Option<&'a str>,
}

#[derive(Serialize)]
struct BlockerCount {
    blocker: SkipBlocker,
    /// Takes where this was the first check to fail.
    first_blocker: usize,
    /// Takes where this check failed, alone or not.
    any_blocker: usize,
    /// Takes where nothing else stood in the way of a skip.
    sole_blocker: usize,
}

#[derive(Serialize)]
struct WordLimit {
    /// `null` means no limit.
    max_words: Option<usize>,
    skipped: usize,
    skip_rate: Option<f64>,
}

#[derive(Serialize)]
struct Bucket {
    words: &'static str,
    count: usize,
    skipped: usize,
}

#[derive(Serialize)]
struct Calibration {
    evaluated: usize,
    /// Rows left out because their style never calls Polish.
    polish_disabled: usize,
    skipped: usize,
    lexical_skip_rate: Option<f64>,
    blockers: Vec<BlockerCount>,
    word_limits: Vec<WordLimit>,
    word_buckets: Vec<Bucket>,
}

/// Skip counts of one policy over the unlabelled takes.
#[derive(Serialize)]
struct PolicySkips {
    evaluated: usize,
    skipped: usize,
    lexical_skip_rate: Option<f64>,
}

#[derive(Serialize)]
struct Current {
    baseline_skip_rs: PolicySkips,
    candidate_lexical_shadow: PolicySkips,
}

#[derive(Serialize)]
struct Hypothetical {
    baseline_skip_rs: Calibration,
    candidate_lexical_shadow: PolicySkips,
}

#[derive(Serialize)]
struct AfterFormat {
    assumption: &'static str,
    /// The same takes as dictated; full calibration is in `unlabeled`.
    #[serde(skip_serializing_if = "Option::is_none")]
    current: Option<Current>,
    #[serde(skip_serializing_if = "Option::is_none")]
    hypothetical: Option<Hypothetical>,
    #[serde(skip_serializing_if = "Option::is_none")]
    hosted_polish_input: Option<Hypothetical>,
}

#[derive(Serialize)]
struct Report {
    /// Assumed for replay rows and weak-label cases that name no language;
    /// never for the labelled matrix or calibration.
    #[serde(skip_serializing_if = "Option::is_none")]
    default_language: Option<String>,
    #[serde(flatten)]
    score: skip_score::Report,
    #[serde(skip_serializing_if = "Option::is_none")]
    labeled_calibration: Option<Calibration>,
    #[serde(skip_serializing_if = "Option::is_none")]
    unlabeled: Option<Calibration>,
    #[serde(skip_serializing_if = "Option::is_none")]
    weak_labels: Option<WeakLabels>,
    /// Present whenever the input holds replay lines, skipped ones included.
    #[serde(flatten)]
    skipped_rows: Option<SkippedRows>,
    #[serde(skip_serializing_if = "Option::is_none")]
    after_format: Option<AfterFormat>,
}

fn ratio(numerator: usize, denominator: usize) -> Option<f64> {
    (denominator > 0).then(|| numerator as f64 / denominator as f64)
}

/// `None` when there are no rows at all.
fn calibrate<'a>(takes: impl Iterator<Item = Take<'a>>) -> Option<Calibration> {
    let mut result = Calibration {
        evaluated: 0,
        polish_disabled: 0,
        skipped: 0,
        lexical_skip_rate: None,
        blockers: SkipBlocker::ALL
            .iter()
            .map(|&blocker| BlockerCount {
                blocker,
                first_blocker: 0,
                any_blocker: 0,
                sole_blocker: 0,
            })
            .collect(),
        word_limits: WORD_LIMITS
            .iter()
            .map(|&max_words| WordLimit {
                max_words,
                skipped: 0,
                skip_rate: None,
            })
            .collect(),
        word_buckets: BUCKETS
            .iter()
            .map(|&(words, _)| Bucket {
                words,
                count: 0,
                skipped: 0,
            })
            .collect(),
    };
    for take in takes {
        let preset = take.style.preset();
        if !preset.requires_ai_formatting() {
            result.polish_disabled += 1;
            continue;
        }
        // One scan per take: a word limit only ever adds `WordLimit`.
        let mut current =
            skip_blockers_with_word_limit(take.input, preset, take.language, POLICY, None);
        let unlimited = current.is_empty();
        let words = take.input.split_whitespace().count();
        if words > DEFAULT_MAX_WORDS {
            current.push(SkipBlocker::WordLimit);
            // Variants are declared in check order.
            current.sort_unstable();
        }
        let skipped = usize::from(current.is_empty());
        result.evaluated += 1;
        result.skipped += skipped;
        for count in &mut result.blockers {
            count.first_blocker += usize::from(current.first() == Some(&count.blocker));
            count.any_blocker += usize::from(current.contains(&count.blocker));
            count.sole_blocker += usize::from(current == [count.blocker]);
        }
        for limit in &mut result.word_limits {
            let fits = limit.max_words.is_none_or(|cap| words <= cap);
            limit.skipped += usize::from(unlimited && fits);
        }
        if let Some(index) = BUCKETS.iter().position(|&(_, upper)| words <= upper) {
            result.word_buckets[index].count += 1;
            result.word_buckets[index].skipped += skipped;
        }
    }
    if result.evaluated == 0 && result.polish_disabled == 0 {
        return None;
    }
    result.lexical_skip_rate = ratio(result.skipped, result.evaluated);
    for limit in &mut result.word_limits {
        limit.skip_rate = ratio(limit.skipped, result.evaluated);
    }
    Some(result)
}

fn policy_skips(evaluated: usize, skipped: usize) -> PolicySkips {
    PolicySkips {
        evaluated,
        skipped,
        lexical_skip_rate: ratio(skipped, evaluated),
    }
}

/// The experimental policy over the takes `calibrate` evaluates.
fn candidate_skips<'a>(takes: impl Iterator<Item = Take<'a>>) -> PolicySkips {
    let (_, decide) = DECIDERS[1];
    let (mut evaluated, mut skipped) = (0, 0);
    for take in takes {
        let preset = take.style.preset();
        if preset.requires_ai_formatting() {
            evaluated += 1;
            skipped += usize::from(decide(take.input, preset, take.language));
        }
    }
    policy_skips(evaluated, skipped)
}

/// Calibrates both policies over each take's text as `stage` rewrites it.
fn staged<'a>(
    takes: impl Iterator<Item = Take<'a>>,
    stage: impl Fn(Take<'a>) -> String,
) -> Option<Hypothetical> {
    let staged: Vec<_> = takes.map(|take| (stage(take), take)).collect();
    let prepared = || {
        staged.iter().map(|(text, take)| Take {
            input: text,
            ..*take
        })
    };
    calibrate(prepared()).map(|calibration| Hypothetical {
        baseline_skip_rs: calibration,
        candidate_lexical_shadow: candidate_skips(prepared()),
    })
}

/// Scores the unlabelled takes as dictated, as hosted Polish receives them and
/// again after formatting.
fn compare_after_format<'a>(
    takes: impl Iterator<Item = Take<'a>> + Clone,
    raw: Option<&Calibration>,
) -> AfterFormat {
    AfterFormat {
        assumption: after_format::CAVEAT,
        current: raw.map(|raw| Current {
            baseline_skip_rs: policy_skips(raw.evaluated, raw.skipped),
            candidate_lexical_shadow: candidate_skips(takes.clone()),
        }),
        hypothetical: staged(takes.clone(), |take| {
            after_format::prepare(take.input, take.engine, take.language)
        }),
        hosted_polish_input: staged(takes, |take| {
            after_format::hosted_polish_input(take.input, take.language)
        }),
    }
}

fn evaluate(
    rows: &Rows,
    default_language: Option<&str>,
    weak_labels: Option<WeakLabels>,
    after_format: bool,
) -> Report {
    let Rows {
        golden,
        replay,
        skipped,
    } = rows;
    let takes = |labeled: bool| {
        golden
            .iter()
            .filter(move |case| case.safe_to_skip.is_some() == labeled)
            .map(|case| Take {
                input: &case.input,
                style: case.style,
                language: case.language.as_deref(),
                engine: None,
            })
    };
    let mut score = skip_score::evaluate(golden);
    score.case_count += replay.len();
    score.unlabeled_count += replay.len();
    // With nothing labelled there is no precision or recall to report.
    if golden.iter().all(|case| case.safe_to_skip.is_none()) {
        score.policies.clear();
    }
    let replayed = replay.iter().map(|row| Take {
        input: &row.input,
        style: row.style.unwrap_or(Style::Clean),
        language: row.language.as_deref().or(default_language),
        engine: row.engine.as_deref(),
    });
    let unlabeled_takes = takes(false).chain(replayed);
    let unlabeled = calibrate(unlabeled_takes.clone());
    let after_format =
        after_format.then(|| compare_after_format(unlabeled_takes, unlabeled.as_ref()));
    let has_replay_lines =
        !replay.is_empty() || skipped.skipped_empty_rows + skipped.skipped_error_rows > 0;
    Report {
        default_language: default_language.map(str::to_owned),
        score,
        labeled_calibration: calibrate(takes(true)),
        unlabeled,
        weak_labels,
        skipped_rows: has_replay_lines.then_some(*skipped),
        after_format,
    }
}

/// Writes the JSON and Markdown reports and returns the scoreboard.
pub(super) fn write_report(
    out: &Path,
    input: &Path,
    default_language: Option<&str>,
    weak_labels: Option<WeakLabels>,
    after_format: bool,
) -> super::EvalResult<String> {
    let rows = load(input)?;
    let report = evaluate(&rows, default_language, weak_labels, after_format);
    let scoreboard = scoreboard(&report);
    let mut markdown = scoreboard.clone();
    for policy in &report.score.policies {
        let _ = writeln!(
            markdown,
            "\n## {}\n\nFalse skips: {}\n\nMissed skips: {}",
            policy.policy,
            policy.false_skip_ids.join(", "),
            policy.missed_skip_ids.join(", ")
        );
    }
    fs::create_dir_all(out).map_err(|_| "Cannot create scorecard directory")?;
    fs::write(
        out.join("skip-shadow.json"),
        serde_json::to_vec_pretty(&report)?,
    )
    .map_err(|_| "Cannot write skip report JSON")?;
    fs::write(out.join("skip-shadow.md"), markdown)
        .map_err(|_| "Cannot write skip report Markdown")?;
    Ok(scoreboard)
}

#[cfg(test)]
#[path = "../skip_report_tests.rs"]
mod tests;
