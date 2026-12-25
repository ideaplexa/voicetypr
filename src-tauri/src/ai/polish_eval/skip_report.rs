//! `--skip-shadow` calibration: why takes miss the skip, what other word limits
//! would change, and the scoreboard. Accepts golden cases and unlabelled replay
//! rows. Reports carry counts only, plus case ids for labelled cases: never
//! text, input paths or anything from an unlabelled row but its counts.
use super::{
    after_format,
    skip_score::{self, Matrix, DECIDERS, POLICY},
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
    #[serde(alias = "text", alias = "transcript", alias = "recognized_text")]
    input: String,
    language: Option<String>,
    style: Option<Style>,
    /// Only read by `--after-format`.
    engine: Option<String>,
}

/// Every key that carries a replay row's text.
const TEXT_KEYS: [&str; 4] = ["text", "input", "transcript", "recognized_text"];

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

/// Golden cases stay strict. A line with no golden-only field may instead be a
/// replay row; a broken golden case is never silently read as unlabelled.
fn load(path: &Path) -> super::EvalResult<Rows> {
    let file = fs::File::open(path).map_err(|_| "Cannot open evaluation data")?;
    let (mut golden, mut replay) = (Vec::new(), Vec::new());
    let mut skipped = SkippedRows::default();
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
        let has_text = TEXT_KEYS.iter().any(|key| value.get(key).is_some());
        if let Some(error) = value.get("error") {
            let reported = error.as_str().is_some_and(|error| !error.is_empty());
            // An error beside text is ambiguous: neither skip nor score it.
            match (has_text, reported) {
                (false, true) => {
                    skipped.skipped_error_rows += 1;
                    continue;
                }
                _ => return Err(invalid().into()),
            }
        }
        // `input` is the golden field, so an empty one stays an error.
        let golden_field = value.get("input").is_some();
        let row: ReplayRow = serde_json::from_value(value).map_err(|_| invalid())?;
        if row.input.is_empty() {
            if golden_field {
                return Err(invalid().into());
            }
            skipped.skipped_empty_rows += 1;
            continue;
        }
        replay.push(row);
    }
    super::check_golden(&golden)?;
    if golden.is_empty() && replay.is_empty() {
        return Err("Evaluation set is empty".into());
    }
    Ok(Rows {
        golden,
        replay,
        skipped,
    })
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

/// Scores the unlabelled takes as dictated and again after formatting.
fn compare_after_format<'a>(
    takes: impl Iterator<Item = Take<'a>> + Clone,
    raw: Option<&Calibration>,
) -> AfterFormat {
    let formatted: Vec<_> = takes
        .clone()
        .map(|take| {
            let text = after_format::prepare(take.input, take.engine, take.language);
            (text, take)
        })
        .collect();
    let prepared = || {
        formatted.iter().map(|(text, take)| Take {
            input: text,
            ..*take
        })
    };
    AfterFormat {
        assumption: after_format::CAVEAT,
        current: raw.map(|raw| Current {
            baseline_skip_rs: policy_skips(raw.evaluated, raw.skipped),
            candidate_lexical_shadow: candidate_skips(takes),
        }),
        hypothetical: calibrate(prepared()).map(|calibration| Hypothetical {
            baseline_skip_rs: calibration,
            candidate_lexical_shadow: candidate_skips(prepared()),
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

fn after_format_tables(out: &mut String, after: &AfterFormat) {
    let _ = writeln!(
        out,
        "\n## Unlabelled: current and after format\n\n{}",
        after.assumption
    );
    let (Some(current), Some(hypothetical)) = (&after.current, &after.hypothetical) else {
        out.push_str("\nNo unlabelled rows.\n");
        return;
    };
    let formatted = &hypothetical.baseline_skip_rs;
    let formatted_baseline = policy_skips(formatted.evaluated, formatted.skipped);
    out.push_str("\n| Policy | Input | Evaluated | Skipped | Lexical skip rate |\n|---|---|---:|---:|---:|\n");
    for (policy, input, skips) in [
        ("baseline_skip_rs", "current", &current.baseline_skip_rs),
        ("baseline_skip_rs", "after format", &formatted_baseline),
        (
            "candidate_lexical_shadow",
            "current",
            &current.candidate_lexical_shadow,
        ),
        (
            "candidate_lexical_shadow",
            "after format",
            &hypothetical.candidate_lexical_shadow,
        ),
    ] {
        let _ = writeln!(
            out,
            "| {policy} | {input} | {} | {} | {} |",
            skips.evaluated,
            skips.skipped,
            percent(skips.lexical_skip_rate)
        );
    }
    calibration_tables(out, "Unlabelled after format (hypothetical)", formatted);
}

/// The scoreboard printed to stdout, and the body of the Markdown report.
fn scoreboard(report: &Report) -> String {
    let score = &report.score;
    let mut out = format!(
        "# Polish skip shadow\n\nCases {}, unlabelled {}, labelled with Polish disabled {}.\n",
        score.case_count, score.unlabeled_count, score.polish_disabled_count
    );
    if let Some(skipped) = report
        .skipped_rows
        .filter(|rows| rows.skipped_empty_rows + rows.skipped_error_rows > 0)
    {
        let _ = writeln!(
            out,
            "\nReplay rows not evaluated: {} empty, {} recognizer errors.",
            skipped.skipped_empty_rows, skipped.skipped_error_rows
        );
    }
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
    if let Some(after) = &report.after_format {
        after_format_tables(&mut out, after);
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
