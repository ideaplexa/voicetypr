//! `--skip-shadow` calibration: why takes miss the skip, what other word limits
//! would change, and the scoreboard. Accepts golden cases and unlabelled replay
//! rows. Reports carry counts only, plus case ids for labelled cases: never
//! text, input paths or anything from an unlabelled row but its counts.
use super::{
    skip_score::{self, Matrix, POLICY},
    weak_labels::{self, WeakLabels},
};
use crate::ai::{
    polish_cli::Style,
    polish_score::GoldenCase,
    skip::{skip_blockers_with_word_limit, SkipBlocker, DEFAULT_MAX_WORDS},
};
use serde::{Deserialize, Serialize};
use std::{
    fmt::Write as _,
    fs,
    io::{BufRead, BufReader},
    path::Path,
};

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
const PRODUCTION_NOTE: &str = "Lexical skip rate only: the app decides after deterministic cleanup and inline edits, and never skips when learned tone, translation, Indic output or spoken punctuation apply.";

/// A real-speech row with no labels. Other fields, ids included, are dropped.
#[derive(Deserialize)]
struct ReplayRow {
    #[serde(alias = "text", alias = "transcript")]
    input: String,
    language: Option<String>,
    style: Option<Style>,
}

/// One take as the skip decision sees it.
struct Take<'a> {
    input: &'a str,
    style: Style,
    language: Option<&'a str>,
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
}

/// Golden cases stay strict. A line with no golden-only field may instead be a
/// replay row; a broken golden case is never silently read as unlabelled.
fn load(path: &Path) -> super::EvalResult<(Vec<GoldenCase>, Vec<ReplayRow>)> {
    let file = fs::File::open(path).map_err(|_| "Cannot open evaluation data")?;
    let (mut golden, mut replay) = (Vec::new(), Vec::new());
    for (index, line) in BufReader::new(file).lines().enumerate() {
        let line = line.map_err(|_| "Cannot read evaluation data")?;
        let invalid = || format!("Invalid evaluation JSON at line {}", index + 1);
        if let Ok(case) = serde_json::from_str::<GoldenCase>(&line) {
            golden.push(case);
            continue;
        }
        let value: serde_json::Value = serde_json::from_str(&line).map_err(|_| invalid())?;
        let golden_only = ["expect", "tags", "safe_to_skip"];
        if !value.is_object() || golden_only.iter().any(|key| value.get(key).is_some()) {
            return Err(invalid().into());
        }
        let row: ReplayRow = serde_json::from_value(value).map_err(|_| invalid())?;
        if row.input.is_empty() {
            return Err(invalid().into());
        }
        replay.push(row);
    }
    super::check_golden(&golden)?;
    if golden.is_empty() && replay.is_empty() {
        return Err("Evaluation set is empty".into());
    }
    Ok((golden, replay))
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

fn evaluate(
    golden: &[GoldenCase],
    replay: &[ReplayRow],
    default_language: Option<&str>,
    weak_labels: Option<WeakLabels>,
) -> Report {
    let takes = |labeled: bool| {
        golden
            .iter()
            .filter(move |case| case.safe_to_skip.is_some() == labeled)
            .map(|case| Take {
                input: &case.input,
                style: case.style,
                language: case.language.as_deref(),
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
    });
    Report {
        default_language: default_language.map(str::to_owned),
        score,
        labeled_calibration: calibrate(takes(true)),
        unlabeled: calibrate(takes(false).chain(replayed)),
        weak_labels,
    }
}

fn percent(rate: Option<f64>) -> String {
    rate.map(|r| format!("{:.1}%", r * 100.0))
        .unwrap_or_else(|| "N/A".into())
}

fn matrix_table(out: &mut String, score: &skip_score::Report) {
    out.push_str("\n## Labelled\n\n| Policy | Language | Labelled | TP | FP | TN | FN | Precision | Recall | False skip |\n|---|---|---:|---:|---:|---:|---:|---:|---:|---:|\n");
    for policy in &score.policies {
        let rows = std::iter::once(("all", &policy.overall)).chain(
            policy
                .per_language
                .iter()
                .map(|(language, matrix)| (language.as_str(), matrix)),
        );
        for (language, m) in rows {
            matrix_row(out, policy.policy, language, m);
        }
    }
}

fn matrix_row(out: &mut String, policy: &str, language: &str, m: &Matrix) {
    let _ = writeln!(
        out,
        "| {policy} | {language} | {} | {} | {} | {} | {} | {} | {} | {} |",
        m.labeled_count,
        m.tp,
        m.fp,
        m.tn,
        m.fn_count,
        percent(m.skip_precision),
        percent(m.skip_recall),
        percent(m.false_skip_rate)
    );
}

fn calibration_tables(out: &mut String, title: &str, c: &Calibration) {
    let _ = writeln!(
        out,
        "\n## {title}: baseline_skip_rs\n\n| Evaluated | Polish disabled | Skipped | Lexical skip rate |\n|---:|---:|---:|---:|\n| {} | {} | {} | {} |",
        c.evaluated,
        c.polish_disabled,
        c.skipped,
        percent(c.lexical_skip_rate)
    );
    out.push_str("\n| Blocker | First | Any | Sole |\n|---|---:|---:|---:|\n");
    for b in &c.blockers {
        let _ = writeln!(
            out,
            "| {} | {} | {} | {} |",
            b.blocker.code(),
            b.first_blocker,
            b.any_blocker,
            b.sole_blocker
        );
    }
    out.push_str("\n| Word limit | Skipped | Lexical skip rate |\n|---|---:|---:|\n");
    for limit in &c.word_limits {
        let cap = limit
            .max_words
            .map_or_else(|| "none".into(), |cap| cap.to_string());
        let _ = writeln!(
            out,
            "| {cap} | {} | {} |",
            limit.skipped,
            percent(limit.skip_rate)
        );
    }
    out.push_str("\n| Words | Takes | Skipped |\n|---|---:|---:|\n");
    for bucket in &c.word_buckets {
        let _ = writeln!(
            out,
            "| {} | {} | {} |",
            bucket.words, bucket.count, bucket.skipped
        );
    }
}

/// The scoreboard printed to stdout, and the body of the Markdown report.
fn scoreboard(report: &Report) -> String {
    let score = &report.score;
    let mut out = format!(
        "# Polish skip shadow\n\nCases {}, unlabelled {}, labelled with Polish disabled {}.\n",
        score.case_count, score.unlabeled_count, score.polish_disabled_count
    );
    if let Some(language) = &report.default_language {
        let _ = writeln!(
            out,
            "\nAssumed default language: {language}, only for replay rows and weak-label cases that name none; mixed-language or code-switching takes among them are evaluated as {language}."
        );
    }
    if !score.policies.is_empty() {
        matrix_table(&mut out, score);
    }
    if let Some(calibration) = &report.labeled_calibration {
        calibration_tables(&mut out, "Labelled calibration", calibration);
    }
    if let Some(calibration) = &report.unlabeled {
        calibration_tables(&mut out, "Unlabelled", calibration);
        let _ = writeln!(out, "\n{PRODUCTION_NOTE}");
    }
    if let Some(weak) = &report.weak_labels {
        weak_labels::markdown(&mut out, weak);
    }
    out
}

/// Writes the JSON and Markdown reports and returns the scoreboard.
pub(super) fn write_report(
    out: &Path,
    input: &Path,
    default_language: Option<&str>,
    weak_labels: Option<WeakLabels>,
) -> super::EvalResult<String> {
    let (golden, replay) = load(input)?;
    let report = evaluate(&golden, &replay, default_language, weak_labels);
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
