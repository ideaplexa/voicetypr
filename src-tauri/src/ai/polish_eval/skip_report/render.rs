//! The scoreboard as Markdown, used for stdout and the report file.
use super::{policy_skips, AfterFormat, Calibration, Report};
use crate::ai::polish_eval::{
    skip_score::{self, Matrix},
    weak_labels,
};
use std::fmt::Write as _;

const PRODUCTION_NOTE: &str = "Lexical skip rate only: the app decides after deterministic cleanup and inline edits, and never skips when learned tone, translation, Indic output or spoken punctuation apply.";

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
pub(super) fn scoreboard(report: &Report) -> String {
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
