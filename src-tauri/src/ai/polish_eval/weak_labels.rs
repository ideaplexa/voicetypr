//! Offline weak labels for the skip policies: did a recorded Polish response
//! change the take? A change is a disagreement signal, not proof that Polish
//! improved it. Counts and provider/model labels only: no text, ids or paths.
use super::{
    fixture::{Groups, Response},
    skip_score::DECIDERS,
};
use crate::ai::{polish::PolishOutcome, polish_score::GoldenCase};
use serde::Serialize;
use std::fmt::Write as _;

#[derive(Serialize)]
struct PolicyCounts {
    policy: &'static str,
    skip_changed: usize,
    skip_unchanged: usize,
    run_changed: usize,
    run_unchanged: usize,
    /// `null` when the policy would skip none of the eligible takes.
    changed_among_skips_rate: Option<f64>,
}

#[derive(Serialize)]
struct Group {
    provider: String,
    model: String,
    /// Matched responses with a `polished` outcome after the guard.
    eligible: usize,
    excluded_skipped: usize,
    excluded_fallback: usize,
    excluded_unknown_outcome: usize,
    excluded_polish_disabled: usize,
    unmatched_cases: usize,
    policies: Vec<PolicyCounts>,
}

#[derive(Serialize)]
pub(super) struct WeakLabels {
    groups: Vec<Group>,
}

/// `default_language` stands in only for cases that name no language.
pub(super) fn evaluate(
    golden: &[GoldenCase],
    groups: &Groups,
    default_language: Option<&str>,
) -> WeakLabels {
    WeakLabels {
        groups: groups
            .iter()
            .map(|((provider, model), rows)| {
                let mut group = Group {
                    provider: provider.clone(),
                    model: model.clone(),
                    eligible: 0,
                    excluded_skipped: 0,
                    excluded_fallback: 0,
                    excluded_unknown_outcome: 0,
                    excluded_polish_disabled: 0,
                    // Ids are unique per group and known, checked on load.
                    unmatched_cases: golden.len() - rows.len(),
                    policies: DECIDERS
                        .iter()
                        .map(|&(policy, _)| PolicyCounts {
                            policy,
                            skip_changed: 0,
                            skip_unchanged: 0,
                            run_changed: 0,
                            run_unchanged: 0,
                            changed_among_skips_rate: None,
                        })
                        .collect(),
                };
                for (case, response) in rows {
                    add(&mut group, case, response, default_language);
                }
                for counts in &mut group.policies {
                    let skips = counts.skip_changed + counts.skip_unchanged;
                    counts.changed_among_skips_rate =
                        (skips > 0).then(|| counts.skip_changed as f64 / skips as f64);
                }
                group
            })
            .collect(),
    }
}

fn add(group: &mut Group, case: &GoldenCase, response: &Response, default_language: Option<&str>) {
    let preset = case.style.preset();
    if !preset.requires_ai_formatting() {
        group.excluded_polish_disabled += 1;
        return;
    }
    match response.outcome {
        Some(PolishOutcome::Polished) => group.eligible += 1,
        // A skipped response is the production policy's own answer.
        Some(PolishOutcome::Skipped) => {
            group.excluded_skipped += 1;
            return;
        }
        // A failed or rejected response only looks unchanged.
        Some(PolishOutcome::FallbackRaw) => {
            group.excluded_fallback += 1;
            return;
        }
        None => {
            group.excluded_unknown_outcome += 1;
            return;
        }
    }
    let changed = response.output != case.input;
    let language = case.language.as_deref().or(default_language);
    for (&(_, decide), counts) in DECIDERS.iter().zip(&mut group.policies) {
        let count = match (decide(&case.input, preset, language), changed) {
            (true, true) => &mut counts.skip_changed,
            (true, false) => &mut counts.skip_unchanged,
            (false, true) => &mut counts.run_changed,
            (false, false) => &mut counts.run_unchanged,
        };
        *count += 1;
    }
}

pub(super) fn markdown(out: &mut String, weak: &WeakLabels) {
    out.push_str("\n## Weak labels from recorded Polish\n\n\"Changed\" means the recorded output differs from the input: a disagreement signal, not proof that Polish improved the take. Only `polished` responses count.\n\n| Provider | Model | Eligible | Excluded: skipped | Excluded: fallback | Excluded: unknown outcome | Excluded: Polish disabled | Unmatched cases |\n|---|---|---:|---:|---:|---:|---:|---:|\n");
    for g in &weak.groups {
        let _ = writeln!(
            out,
            "| {} | {} | {} | {} | {} | {} | {} | {} |",
            g.provider,
            g.model,
            g.eligible,
            g.excluded_skipped,
            g.excluded_fallback,
            g.excluded_unknown_outcome,
            g.excluded_polish_disabled,
            g.unmatched_cases
        );
    }
    out.push_str("\n| Provider | Model | Policy | Skip, changed | Skip, unchanged | Run, changed | Run, unchanged | Changed among skips |\n|---|---|---|---:|---:|---:|---:|---:|\n");
    for g in &weak.groups {
        for p in &g.policies {
            let rate = p
                .changed_among_skips_rate
                .map(|r| format!("{:.1}%", r * 100.0))
                .unwrap_or_else(|| "N/A".into());
            let _ = writeln!(
                out,
                "| {} | {} | {} | {} | {} | {} | {} | {rate} |",
                g.provider,
                g.model,
                p.policy,
                p.skip_changed,
                p.skip_unchanged,
                p.run_changed,
                p.run_unchanged
            );
        }
    }
}

#[cfg(test)]
#[path = "../weak_labels_tests.rs"]
mod tests;
